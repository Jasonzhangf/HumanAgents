//! Stalled-task watchdog, recoverable-blocked detection, and per-project dispatch overrides
//! extracted from `queue_pump.rs`.

use crate::pause_control::{
    infer_task_agent_key, is_task_gated, InferencePauseState, StartupInferenceGateState,
};
use crate::projection::is_task_archived;
use crate::queue_pump::{
    append_lifecycle_event, publish_task_state, HANDED_OFF_POLL_SECS, IDLE_WAITING_STALE_SECS,
    MAX_AUTO_RECOVERY_WAVES, RECOVERABLE_BLOCKED_STALE_SECS, ZOMBIE_RUNNING_STALE_SECS,
};
use crate::runtime::MiniRuntime;
use crate::util::{now_ms, now_rfc3339};
use crate::watchdog_policy::{evaluate_swarm_stall_cause, SwarmStallInput};
use mini_config::{ErrorRecoveryClass, TaskEvent, TaskSnapshot, TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn format_downstream_watchdog_snapshot(
    rt: &MiniRuntime,
    manager_task_id: &str,
    project_id: Option<&str>,
    reason: &str,
    children: &[&TaskSnapshot],
    now_utc: chrono::DateTime<chrono::Utc>,
) -> String {
    let mut lines = vec![format!(
        "[Downstream Watchdog Snapshot] stallCause={reason} reason={reason} liveChildren={}",
        children.len()
    )];
    for c in children {
        let active = rt.scheduler.is_active(&c.task_id);
        let idle_secs = chrono::DateTime::parse_from_rfc3339(&c.updated_at)
            .map(|dt| now_utc.signed_duration_since(dt.with_timezone(&chrono::Utc)).num_seconds().max(0))
            .unwrap_or(0);
        let err_part = c
            .last_error
            .as_ref()
            .map(|e| format!(" err={}", crate::turn_telemetry::truncate_chars(&e.message, 80)))
            .unwrap_or_default();
        let title = crate::turn_telemetry::truncate_chars(c.title.trim(), 60);
        lines.push(format!(
            "- {} owner={} status={:?} active={} idleSecs={}{} | {title}",
            c.task_id, c.current_owner, c.status, active, idle_secs, err_part
        ));
    }
    if let Some(probe) = crate::runtime_probe::format_manager_drift_probe_section(rt, manager_task_id, project_id) {
        lines.push(probe);
    }
    lines.push(
        "Review each child delta: keep waiting if actively building/testing; close/review ready_for_review children immediately; steer stalled or drifting workers once, or stop & respawn with a cleaner plan."
            .to_string(),
    );
    lines.join("\n")
}

/// Shared predicate identifying `Blocked` tasks eligible for automatic transient recovery.
pub(crate) fn is_recoverable_blocked_task(task: &TaskSnapshot) -> bool {
    task.status == TaskStatus::Blocked
        && !task.quarantined
        && !task.directive.trim().is_empty()
        && task.last_error.as_ref().is_none_or(|err| {
            err.retryable
                && !matches!(
                    err.recovery_class,
                    Some(
                        ErrorRecoveryClass::TerminalLogic
                            | ErrorRecoveryClass::RequiresUserDecision
                    )
                )
        })
}


/// Periodically heal zombie-`Running` tasks (inactive >10s) and wake idle `Waiting`
/// tasks (no `pending_ask`/`pending_approval`, no live children, no pending timers or
/// running managed exec jobs, stale >60s).
pub fn reconcile_stalled_tasks(rt: &MiniRuntime) {
    let pause = InferencePauseState::load_from_store(&rt.store);
    let gate = StartupInferenceGateState::load_from_store(&rt.store);
    if pause.global_paused || gate.paused {
        return;
    }
    let now_utc = chrono::Utc::now();
    let snap = rt.store.snapshot();
    let parents_with_live_children = crate::task_lifecycle::collect_ancestors_with_inflight_children(
        &snap.tasks.values().collect::<Vec<_>>(),
    );
    let pending_timer_tids = crate::boot_recovery::load_pending_timer_task_ids(&rt.store);
    let running_exec_tids: BTreeSet<String> = rt
        .exec_jobs
        .lock()
        .map(|jobs| {
            jobs.values()
                .filter(|j| j.status.eq_ignore_ascii_case("running"))
                .map(|j| j.task_id.clone())
                .collect()
        })
        .unwrap_or_default();

    let mut reconciled: Vec<(TaskSnapshot, &'static str, Option<String>)> = Vec::new();
    let now_epoch_ms = now_ms();
    for task in snap.tasks.values() {
        if task.quarantined || is_task_archived(task) {
            continue;
        }
        let ak = infer_task_agent_key(task);
        if pause.is_task_paused(task, &ak) || is_task_gated(&gate, &task.task_id) {
            continue;
        }
        let Ok(updated) = chrono::DateTime::parse_from_rfc3339(&task.updated_at) else {
            continue;
        };
        let age_secs = now_utc
            .signed_duration_since(updated.with_timezone(&chrono::Utc))
            .num_seconds();
        let waves = task
            .extra
            .get("autoRecoveryWaves")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut watchdog_note: Option<String> = None;
        let live_children: Vec<&TaskSnapshot> = if task.status == TaskStatus::Waiting
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
        {
            crate::task_lifecycle::collect_non_terminal_descendants(&snap.tasks, &task.task_id)
        } else {
            Vec::new()
        };
        let reason = if task.status == TaskStatus::Running
            && !rt.scheduler.is_active(&task.task_id)
            && age_secs > ZOMBIE_RUNNING_STALE_SECS
        {
            Some("reconcile_zombie_running")
        } else if task.status == TaskStatus::Waiting
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !live_children.is_empty()
        {
            let has_ready_for_review = live_children
                .iter()
                .any(|c| c.status == TaskStatus::ReadyForReview);
            let all_children_inactive = live_children.iter().all(|c| {
                !rt.scheduler.is_active(&c.task_id) && c.status != TaskStatus::Queued
            });
            let max_child_idle_secs = live_children
                .iter()
                .filter_map(|c| chrono::DateTime::parse_from_rfc3339(&c.updated_at).ok())
                .map(|dt| now_utc.signed_duration_since(dt.with_timezone(&chrono::Utc)).num_seconds().max(0))
                .max()
                .unwrap_or(0);
            let since_last_check_secs = task
                .extra
                .get("lastSupervisionWakeMs")
                .and_then(Value::as_u64)
                .map(|last_ms| now_epoch_ms.saturating_sub(last_ms) as i64 / 1000)
                .unwrap_or(age_secs);
            let triggered = evaluate_swarm_stall_cause(SwarmStallInput {
                has_ready_for_review,
                all_children_inactive,
                waiting_age_secs: age_secs,
                max_child_idle_secs,
                since_last_check_secs,
            })
            .map(|c| c.as_str());
            if let Some(r) = triggered {
                watchdog_note = Some(format_downstream_watchdog_snapshot(
                    rt, &task.task_id, task.project_id.as_deref(), r, &live_children, now_utc,
                ));
            }
            triggered
        } else if task.status == TaskStatus::Waiting
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !parents_with_live_children.contains(&task.task_id)
            && !pending_timer_tids.contains(&task.task_id)
            && !running_exec_tids.contains(&task.task_id)
            && (!task.directive.trim().is_empty() || !task.title.trim().is_empty())
        {
            let waiting_reason = task
                .extra
                .get("waitingReason")
                .and_then(Value::as_str)
                .unwrap_or("");
            let since_last_check_secs = task
                .extra
                .get("lastSupervisionWakeMs")
                .and_then(Value::as_u64)
                .map(|last_ms| now_epoch_ms.saturating_sub(last_ms) as i64 / 1000)
                .unwrap_or(age_secs);
            if crate::g15_tables::classify_waiting_reason(waiting_reason)
                == Some(crate::g15_tables::WaitingReasonKind::ExplicitHandoff)
            {
                if age_secs > HANDED_OFF_POLL_SECS && since_last_check_secs > HANDED_OFF_POLL_SECS {
                    watchdog_note = Some(format!(
                        "[Watchdog Handoff Check] This task is explicitly waiting (`waitingReason={waiting_reason}`) for external/peer feedback. Check `ledger.op(op=\"board.list\")` first: if the external verdict or reply has arrived, immediately continue executing remaining unfinished phases; if still waiting, you MUST call `turn.end(status=\"handed_off\", summary=\"...\")` to stay waiting — never exit with plain-text status recap."
                    ));
                    Some("reconcile_handed_off_check")
                } else {
                    None
                }
            } else if age_secs > IDLE_WAITING_STALE_SECS {
                watchdog_note = Some(
                    "[Watchdog Idle Wake] All child tasks, timers, and background exec jobs have finished. Inspect the board (`ledger.op(op=\"board.list\")`) and child outcomes, then immediately continue advancing any unfinished phases of your task."
                        .to_string(),
                );
                Some("reconcile_idle_waiting")
            } else {
                None
            }
        } else if task.status == TaskStatus::ReadyForReview
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !parents_with_live_children.contains(&task.task_id)
            && !pending_timer_tids.contains(&task.task_id)
            && !running_exec_tids.contains(&task.task_id)
            && age_secs > IDLE_WAITING_STALE_SECS
            && task.parent_task_id.as_deref().is_none_or(|pid| {
                let p = pid.trim();
                p.is_empty()
                    || snap.tasks.get(p).is_some_and(|pt| {
                        matches!(
                            pt.status,
                            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
                        )
                    })
            })
        {
            Some("reconcile_orphan_ready_for_review")
        } else if is_recoverable_blocked_task(task)
            && age_secs > RECOVERABLE_BLOCKED_STALE_SECS
            && waves < MAX_AUTO_RECOVERY_WAVES
        {
            Some("reconcile_recoverable_blocked")
        } else {
            None
        };
        if let Some(reason) = reason {
            reconciled.push((task.clone(), reason, watchdog_note));
        }
    }

    if reconciled.is_empty() {
        return;
    }
    let stamp = now_rfc3339();
    for (task, reason, watchdog_note) in reconciled {
        let updated = match MiniRuntime::try_apply_mem_durable(
            &rt.store,
            &task,
            TaskEvent::Resume,
            "task.queued",
            BTreeMap::from([("reason".to_string(), json!(reason))]),
            |t| {
                if reason == "reconcile_recoverable_blocked" {
                    let next_wave = t
                        .extra
                        .get("autoRecoveryWaves")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .saturating_add(1);
                    t.extra
                        .insert("autoRecoveryWaves".to_string(), json!(next_wave));
                    t.retry_count = 0;
                }
                if watchdog_note.is_some() {
                    t.extra
                        .insert("lastSupervisionWakeMs".to_string(), json!(now_epoch_ms));
                    t.extra
                        .insert("lastWatchdogWakeReason".to_string(), json!(reason));
                }
                t.stage = TaskStage::Dispatching;
                t.updated_at = stamp.clone();
            },
        ) {
            Ok(u) => u,
            Err(err) => {
                crate::util::log_warn(
                    &format!("queue_watchdog resume rejected for {}", task.task_id),
                    err,
                );
                continue;
            }
        };
        if let Some(note) = watchdog_note {
            append_lifecycle_event(
                rt,
                &updated.task_id,
                "task.steered",
                BTreeMap::from([("message".to_string(), json!(note))]),
            );
        }
        publish_task_state(rt, &updated);
    }
    rt.sync_active_tasks_index();
    rt.queue_notify.notify_one();
}

/// Extract `(max_concurrency, berserk_mode)` for `project_id` from `runtime-settings.json`.
pub(crate) fn extract_project_dispatch_override(
    settings: Option<&Value>,
    project_id: &str,
) -> (Option<usize>, bool) {
    let Some(root) = settings.and_then(Value::as_object) else {
        return (None, false);
    };
    let global_berserk = root
        .get("berserkMode")
        .or_else(|| root.get("berserk_mode"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let proj = root
        .get("projectOverrides")
        .or_else(|| root.get("project_overrides"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(project_id))
        .and_then(Value::as_object);
    let max_conc = proj
        .and_then(|p| p.get("maxConcurrency").or_else(|| p.get("max_concurrency")))
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let berserk = proj
        .and_then(|p| p.get("berserkMode").or_else(|| p.get("berserk_mode")))
        .and_then(Value::as_bool)
        .unwrap_or(global_berserk);
    (max_conc, berserk)
}

