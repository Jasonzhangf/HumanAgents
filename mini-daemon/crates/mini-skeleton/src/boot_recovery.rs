//! Single-owner boot recovery and post-hydration reconciliation for `mini-daemon`.
//!
//! Guarantees:
//! - Never prunes `inference-pause.json` against a partial hot/cold task map.
//! - Reconciles pause state ONCE after `full_hydration_complete` against the full merged snapshot.
//! - Restores every non-terminal pre-restart task state deterministically (`Running`, `Queued`,
//!   `Created`, `Waiting` with human/child/timer guards, orphan `Waiting`, recoverable `Blocked`,
//!   and paused `Stopped/Dispatching`).
//! - Marks pre-restart `running` managed exec jobs as `interrupted_by_restart`.

use crate::declarative_host::DeclarativeHost;
use crate::pause_control::{
    infer_task_agent_key, reconcile_pause_state_in_store, InferencePauseState,
    StartupInferenceGateState,
};
use crate::projection::is_task_archived;
use crate::runtime::{BootRecoveryReport, MiniRuntime};
use crate::util::{log_warn, now_rfc3339};
use mini_config::{ManagedExecJob, TaskEvent, TaskSnapshot, TaskStage, TaskStatus};
use mini_store::{JsonlStore, RuntimeSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Load all task IDs currently referenced by persisted `pending-timers.json` entries.
pub(crate) fn load_pending_timer_task_ids(store: &JsonlStore) -> BTreeSet<String> {
    let path = store.root_dir().join("pending-timers.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return BTreeSet::new();
    };
    let Some(items) = val.as_array() else {
        return BTreeSet::new();
    };
    let mut ids = BTreeSet::new();
    for item in items {
        if let Some(tid) = item
            .get("taskId")
            .or_else(|| item.get("task_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ids.insert(tid.to_string());
        }
    }
    ids
}

/// Mark any persisted managed exec job still `running` from a previous daemon process as
/// `interrupted_by_restart`, persist `managed-exec-jobs.json`, and return affected task IDs.
pub(crate) fn mark_interrupted_exec_jobs_on_boot(
    store: &JsonlStore,
    jobs: &mut BTreeMap<String, ManagedExecJob>,
) -> BTreeSet<String> {
    let mut interrupted_tasks = BTreeSet::new();
    let mut dirty = false;
    let stamp = now_rfc3339();
    for job in jobs.values_mut() {
        if job.status.eq_ignore_ascii_case("running") {
            job.status = "interrupted_by_restart".to_string();
            job.finished_at = Some(stamp.clone());
            interrupted_tasks.insert(job.task_id.clone());
            dirty = true;
        }
    }
    if dirty {
        let list: Vec<ManagedExecJob> = jobs.values().cloned().collect();
        if let Err(err) = store.save_managed_exec_jobs(&list) {
            log_warn("save interrupted managed-exec-jobs.json", err);
        }
    }
    interrupted_tasks
}

/// Returns `true` when `child` is still actively executing or queued/waiting.
/// `Blocked` and `ReadyForReview` children MUST NOT trap parents in `waiting_children`.
pub(crate) fn is_live_inflight_child(child: &TaskSnapshot) -> bool {
    !is_task_archived(child)
        && matches!(
            child.status,
            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running | TaskStatus::Waiting
        )
}

/// Collect parent task IDs that currently have at least one live in-flight non-archived child.
pub(crate) fn collect_parents_with_live_children(
    tasks: &BTreeMap<String, TaskSnapshot>,
) -> BTreeSet<String> {
    tasks
        .values()
        .filter(|child| is_live_inflight_child(child))
        .filter_map(|child| child.parent_task_id.clone())
        .collect()
}

/// Reconcile a task map read-only against `inference-pause.json` and `startup-inference-gate.json`.
/// Never mutates or prunes `inference-pause.json` on disk (call `finalize_post_hydration_recovery`
/// once the full snapshot is merged).
pub(crate) fn recover_task_map(
    tasks: &mut BTreeMap<String, TaskSnapshot>,
    store: &JsonlStore,
    declarative: &DeclarativeHost,
) -> Result<(BootRecoveryReport, Vec<String>), String> {
    let mut report = BootRecoveryReport::default();
    let mut resumed_ids = Vec::new();
    let tunables = declarative.snapshot().bundle.tunables.storage_and_boot.clone();
    let pause = InferencePauseState::load_from_store(store);
    let gate = StartupInferenceGateState::load_from_store(store);
    let pending_timer_tids = load_pending_timer_task_ids(store);
    let parents_with_live_children = collect_parents_with_live_children(tasks);

    let chip = mini_operators::boot_reconcile_chip();
    let policy = mini_operators::BootReconcilePolicy {
        guard: mini_operators::GuardPolicy {
            poison_crash_threshold: tunables.poison_pill_crash_threshold,
            poison_retry_threshold: tunables.poison_pill_retry_threshold,
            ..mini_operators::DEFAULT_GUARD_POLICY
        },
        ..mini_operators::DEFAULT_BOOT_RECONCILE_POLICY
    };

    for task in tasks.values_mut() {
        report.scanned_tasks += 1;
        if is_task_archived(task) {
            continue;
        }
        let ak = infer_task_agent_key(task);
        let is_paused = pause.is_task_paused(task, &ak) || gate.is_task_gated(&task.task_id);
        let is_paused_stop = crate::watchdog_policy::is_paused_freeze_task(task);

        // Keep paused/gated tasks frozen as-is.
        if is_paused {
            continue;
        }
        // A task stopped strictly for pause whose pause entry has already been cleared
        // is eligible to resume automatically on boot.
        if is_paused_stop {
            if !task.directive.trim().is_empty() && !task.quarantined {
                let mut next_status = task.status;
                if let Err(err) =
                    mini_operators::try_apply_task_event(&mut next_status, TaskEvent::Resume)
                {
                    crate::util::log_warn("fsm task transition rejected", err);
                    continue;
                }
                let next_epoch = task.owner_epoch.saturating_add(1);
                if let Err(err) = store.append_journal_entry(
                    &task.task_id,
                    "task.queued",
                    BTreeMap::from([
                        ("reason".to_string(), json!("boot_pause_cleared")),
                        ("ownerEpoch".to_string(), json!(next_epoch)),
                    ]),
                ) {
                    log_warn(&format!("boot_recovery append task.queued for {}", task.task_id), err);
                    continue;
                }
                task.status = next_status;
                task.stage = TaskStage::Dispatching;
                task.extra.remove("pausedFreeze");
                task.owner_epoch = next_epoch;
                report.requeued_tasks += 1;
                resumed_ids.push(task.task_id.clone());
            }
            continue;
        }

        let is_terminal = matches!(
            task.status,
            TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
        );
        if is_terminal {
            continue;
        }

        // Pre-restart Queued tasks keep their state and are prioritized for immediate dispatch.
        if task.status == TaskStatus::Queued {
            if !task.quarantined && !task.directive.trim().is_empty() {
                resumed_ids.push(task.task_id.clone());
            }
            continue;
        }

        let was_running = task.status == TaskStatus::Running;
        let effective_crash_count = if was_running {
            task.crash_count.saturating_add(1)
        } else {
            task.crash_count
        };
        let waiting_human = task.status == TaskStatus::Waiting
            && (task.pending_ask.is_some() || task.pending_approval.is_some());
        let outcome = chip
            .run(
                &policy,
                mini_operators::BootReconcileRequest {
                    is_terminal: false,
                    waiting_human,
                    crash_count: effective_crash_count,
                    retry_count: task.retry_count,
                    recent_startup_crashes: 0,
                    task_age_days: 0,
                    hours_since_compaction: 0,
                    current_epoch: task.owner_epoch,
                    last_applied_epoch: task.owner_epoch,
                },
            )
            .map_err(|e| format!("boot_reconcile_chip failed for {}: {e}", task.task_id))?;

        let is_orphan_waiting = task.status == TaskStatus::Waiting
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !parents_with_live_children.contains(&task.task_id)
            && !pending_timer_tids.contains(&task.task_id)
            && !task.directive.trim().is_empty();
        let is_blocked_resumable = task.status == TaskStatus::Blocked
            && !task.quarantined
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !task.directive.trim().is_empty()
            && effective_crash_count < tunables.poison_pill_crash_threshold;

        let is_owner_review_resumable = task.status == TaskStatus::ReadyForReview
            && task.parent_task_id.is_none()
            && !task.quarantined
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !task.directive.trim().is_empty();

        // Fail-closed FSM + WAL-before-memory: persist crash_count/quarantined BEFORE mutating snapshot.
        if outcome.quarantine_poison_pill && !is_blocked_resumable {
            let mut next_status = task.status;
            if let Err(err) =
                mini_operators::try_apply_task_event(&mut next_status, TaskEvent::EscalateBlock)
            {
                crate::util::log_warn("fsm task transition rejected", err);
                continue;
            }
            let next_epoch = outcome.next_epoch.max(task.owner_epoch.saturating_add(1));
            if let Err(err) = store.append_journal_entry(
                &task.task_id,
                "poison.quarantined",
                BTreeMap::from([
                    ("crashCount".to_string(), json!(effective_crash_count)),
                    ("quarantined".to_string(), json!(true)),
                    ("ownerEpoch".to_string(), json!(next_epoch)),
                ]),
            ) {
                log_warn(&format!("boot_recovery append poison.quarantined for {}", task.task_id), err);
                continue;
            }
            task.crash_count = effective_crash_count;
            task.quarantined = true;
            task.status = next_status;
            task.stage = TaskStage::BlockedEscalated;
            task.owner_epoch = next_epoch;
            report.quarantined_tasks.push(task.task_id.clone());
        } else if was_running
            || (task.status == TaskStatus::Created && !task.directive.trim().is_empty())
            || is_orphan_waiting
            || is_blocked_resumable
            || is_owner_review_resumable
        {
            let mut next_status = task.status;
            if let Err(err) =
                mini_operators::try_apply_task_event(&mut next_status, TaskEvent::Resume)
            {
                crate::util::log_warn("fsm task transition rejected", err);
                continue;
            }
            let (ev_kind, ev_data) = if was_running {
                (
                    "task.lease_recovered",
                    BTreeMap::from([
                        ("crashCount".to_string(), json!(effective_crash_count)),
                        ("ownerEpoch".to_string(), json!(outcome.next_epoch)),
                    ]),
                )
            } else {
                (
                    "task.queued",
                    BTreeMap::from([
                        ("reason".to_string(), json!("boot_recovery")),
                        ("ownerEpoch".to_string(), json!(outcome.next_epoch)),
                    ]),
                )
            };
            if let Err(err) = store.append_journal_entry(&task.task_id, ev_kind, ev_data) {
                log_warn(&format!("boot_recovery append {ev_kind} for {}", task.task_id), err);
                continue;
            }
            if was_running {
                task.crash_count = effective_crash_count;
            }
            if is_blocked_resumable {
                task.retry_count = 0;
                task.last_error = None;
                task.extra.remove("autoRecoveryWaves");
            }
            task.status = next_status;
            task.stage = TaskStage::Dispatching;
            task.owner_epoch = outcome.next_epoch;
            report.requeued_tasks += 1;
            resumed_ids.push(task.task_id.clone());
        }
    }
    Ok((report, resumed_ids))
}

pub(crate) fn run_boot_recovery(
    snap: &mut RuntimeSnapshot,
    store: &JsonlStore,
    declarative: &DeclarativeHost,
) -> Result<(BootRecoveryReport, Vec<String>), String> {
    let (mut report, resumed_ids) = recover_task_map(&mut snap.tasks, store, declarative)?;
    report.skipped_corrupt_lines = snap.skipped_truncated_tails + snap.corrupt_lines_count;
    Ok((report, resumed_ids))
}

/// Runs ONCE after `full_hydration_complete == true` against the COMPLETE merged task map:
/// 1. Safely prunes stale `inference-pause.json` entries (never against a partial map!).
/// 2. Wakes `Waiting` parents whose children already finished (or reached `ReadyForReview`)
///    with no remaining live children, pending timers, or human asks.
/// 3. Flushes `active-tasks-index.json` and notifies `queue_pump`.
pub(crate) fn finalize_post_hydration_recovery(rt: &MiniRuntime) {
    let snap = rt.store.snapshot();
    let pause = reconcile_pause_state_in_store(&rt.store, &snap.tasks);
    let gate = StartupInferenceGateState::load_from_store(&rt.store);
    let pending_timer_tids = load_pending_timer_task_ids(&rt.store);
    let parents_with_live_children = collect_parents_with_live_children(&snap.tasks);

    // Find Waiting parents whose children are all terminal or ReadyForReview (so no child will wake them).
    let mut parents_with_review_child = BTreeSet::new();
    for child in snap.tasks.values() {
        if !is_task_archived(child) && child.status == TaskStatus::ReadyForReview {
            if let Some(pid) = &child.parent_task_id {
                parents_with_review_child.insert(pid.clone());
            }
        }
    }

    let mut to_wake = Vec::new();
    let mut blocked_to_resume = Vec::new();
    for task in snap.tasks.values() {
        if is_task_archived(task) || task.quarantined {
            continue;
        }
        let ak = infer_task_agent_key(task);
        if pause.is_task_paused(task, &ak) || gate.is_task_gated(&task.task_id) {
            continue;
        }
        if task.pending_ask.is_some() || task.pending_approval.is_some() {
            continue;
        }
        if task.status == TaskStatus::Blocked && !task.directive.trim().is_empty() {
            blocked_to_resume.push(task.clone());
            continue;
        }
        if task.status == TaskStatus::ReadyForReview && !task.directive.trim().is_empty() {
            let parent_terminal_or_missing = match task.parent_task_id.as_deref() {
                None => true,
                Some(pid) => snap.tasks.get(pid).is_none_or(|p| {
                    is_task_archived(p)
                        || matches!(
                            p.status,
                            TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                        )
                }),
            };
            if parent_terminal_or_missing {
                blocked_to_resume.push(task.clone());
                continue;
            }
        }
        if task.status != TaskStatus::Waiting {
            continue;
        }
        if pending_timer_tids.contains(&task.task_id) {
            continue;
        }
        let has_live_children = parents_with_live_children.contains(&task.task_id);
        let ready_review_only = parents_with_review_child.contains(&task.task_id)
            && !snap.tasks.values().any(|c| {
                c.parent_task_id.as_deref() == Some(task.task_id.as_str())
                    && is_live_inflight_child(c)
            });
        if (!has_live_children || ready_review_only) && !task.directive.trim().is_empty() {
            to_wake.push((task.clone(), ready_review_only));
        }
    }

    let stamp = now_rfc3339();
    for blocked in blocked_to_resume {
        match MiniRuntime::try_apply_mem_durable(
            &rt.store,
            &blocked,
            TaskEvent::Resume,
            "task.queued",
            BTreeMap::from([("reason".to_string(), json!("boot_blocked_auto_resume"))]),
            |t| {
                t.stage = TaskStage::Dispatching;
                t.retry_count = 0;
                t.last_error = None;
                t.extra.remove("autoRecoveryWaves");
                t.updated_at = stamp.clone();
            },
        ) {
            Ok(updated) => {
                if let Ok(mut guard) = rt.resumed_task_ids.lock() {
                    guard.insert(updated.task_id.clone());
                }
                rt.publish_task_updated_inline(&updated);
            }
            Err(err) => log_warn("boot_recovery blocked_to_resume rejected", err),
        }
    }
    for (parent, review_only) in to_wake {
        let reason = if review_only {
            "boot_child_ready_for_review_wake"
        } else {
            "boot_post_hydration_reconcile"
        };
        match MiniRuntime::try_apply_mem_durable(
            &rt.store,
            &parent,
            TaskEvent::Resume,
            "task.queued",
            BTreeMap::from([("reason".to_string(), json!(reason))]),
            |t| {
                t.stage = TaskStage::Dispatching;
                t.updated_at = stamp.clone();
            },
        ) {
            Ok(updated) => {
                if let Ok(mut guard) = rt.resumed_task_ids.lock() {
                    guard.insert(updated.task_id.clone());
                }
                rt.publish_task_updated_inline(&updated);
            }
            Err(err) => log_warn("boot_recovery wake rejected", err),
        }
    }

    rt.sync_active_tasks_index();
    rt.queue_notify.notify_one();
}
