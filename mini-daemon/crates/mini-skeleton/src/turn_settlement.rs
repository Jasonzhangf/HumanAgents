//! Single-owner turn outcome settlement for `queue_pump`.
//!
//! Guarantees:
//! - During graceful restart freeze (`restarting_freeze` or `outcome.frozen_for_restart`),
//!   NEVER writes `task.stopped` / `task.closed` / `task.failed` — keeps task `Running`.
//! - NEVER prematurely closes a turn that hit `max_steps`, exited empty without progress,
//!   still awaits human input, or still has live children, pending timers, or running exec jobs.

use crate::boot_recovery::load_pending_timer_task_ids;
use crate::runtime::MiniRuntime;
use crate::turn_loop::MultiTurnOutcome;
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    ErrorRecoveryClass, EventScope, RetryDecisionAction, TaskErrorInfo, TaskEvent, TaskSnapshot,
    TaskStage, TaskStatus,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use tokio::sync::Mutex;

/// Fail-closed FSM transition + WAL-before-memory commit helper for `turn_settlement`.
/// Rejects illegal FSM transitions or WAL write errors without mutating stage, memory, or SSE.
fn commit_transition_durable<F>(
    rt: &MiniRuntime,
    latest: &mut TaskSnapshot,
    event: TaskEvent,
    journal_kind: &str,
    journal_data: BTreeMap<String, Value>,
    mutate: F,
) -> Result<(), String>
where
    F: FnOnce(&mut TaskSnapshot),
{
    let updated = MiniRuntime::try_apply_mem_durable(
        &rt.store,
        latest,
        event,
        journal_kind,
        journal_data,
        mutate,
    )?;
    *latest = updated;
    rt.sync_active_tasks_index();
    rt.publish_task_updated_inline(latest);
    Ok(())
}

fn top_level_leader_for_project(project_id: Option<&str>) -> String {
    project_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "global")
        .map(|p| format!("{p}:explicit"))
        .unwrap_or_else(|| "global:ceo".to_string())
}

fn resolve_leader_agent_key(rt: &MiniRuntime, task: &TaskSnapshot) -> Option<String> {
    if let Some(pid) = task
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        if let Some(parent) = rt.store.snapshot().tasks.get(pid) {
            let parent_owner = parent.current_owner.trim();
            if !parent_owner.is_empty() {
                return Some(parent_owner.to_string());
            }
            if let Some(ak) = parent
                .extra
                .get("agentKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(ak.to_string());
            }
        }
    }
    if let Some(leader) = task
        .extra
        .get("leaderAgentKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !leader.eq_ignore_ascii_case(task.current_owner.trim()) {
            return Some(leader.to_string());
        }
    }
    let top_leader = top_level_leader_for_project(task.project_id.as_deref());
    let cur = task.current_owner.trim();
    if !cur.eq_ignore_ascii_case(&top_leader) && !cur.eq_ignore_ascii_case("global:ceo") {
        return Some(top_leader);
    }
    None
}

fn post_blocked_candidate_to_leader(
    rt: &MiniRuntime,
    task: &TaskSnapshot,
    leader_key: &str,
    reported_status: &str,
    summary: &str,
) {
    let short_summary = crate::turn_telemetry::truncate_chars(summary.trim(), 1_500);
    let entry = mini_config::BoardEntry {
        entry_id: format!("brd-blk-{}", uuid::Uuid::new_v4().simple()),
        root_task_id: task
            .parent_task_id
            .clone()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| task.task_id.clone()),
        from_task_id: Some(task.task_id.clone()),
        author_agent_key: task.current_owner.clone(),
        kind: "blocker".to_string(),
        mentions: vec![leader_key.to_string()],
        body: format!(
            "@{leader_key} [blocked_candidate] task={} ({}) reported={} — 请 Leader 判断内部处置或决定是否由你调用 ask.user 征询人类：{}",
            task.task_id, task.title, reported_status, short_summary
        ),
        ticket_id: task.ticket_id.clone(),
        created_at: now_rfc3339(),
        ..mini_config::BoardEntry::default()
    };
    let (raw_scope, scope_pid) = match task
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "global")
    {
        Some(pid) => ("project", pid),
        None => ("global", "global"),
    };
    if let Err(err) = crate::board_ticket::post_scoped_board_message(rt, raw_scope, scope_pid, entry)
    {
        log_warn(
            &format!("post blocked_candidate board entry for {}", task.task_id),
            err,
        );
    }
}

fn has_running_exec_job(rt: &MiniRuntime, task_id: &str) -> bool {
    rt.exec_jobs
        .lock()
        .map(|jobs| {
            jobs.values()
                .any(|j| j.task_id == task_id && j.status.eq_ignore_ascii_case("running"))
        })
        .unwrap_or(false)
}

/// Settle a completed `run_multi_turn_agent_with_permits` call cleanly.
pub async fn settle_dispatched_turn_ok(
    rt: &MiniRuntime,
    original_task: TaskSnapshot,
    outcome: MultiTurnOutcome,
    cooldowns: &Mutex<BTreeMap<String, u64>>,
) {
    // 1. Graceful restart freeze MUST be the very first check: zero WAL/status mutations.
    if rt.restarting_freeze.load(Ordering::SeqCst) || outcome.frozen_for_restart {
        return;
    }

    let task_id = original_task.task_id.clone();
    cooldowns.lock().await.remove(&task_id);

    let mut latest = rt
        .store
        .snapshot()
        .tasks
        .get(&task_id)
        .cloned()
        .unwrap_or(original_task);

    // 2. Respect explicit tool-driven transitions (`task.close`, `task.handoff`, `pause`).
    if latest.status != TaskStatus::Running {
        return;
    }

    latest.updated_at = now_rfc3339();
    let final_summary = outcome.final_reply.clone();
    if !final_summary.is_empty() {
        latest
            .extra
            .insert("summary".to_string(), Value::String(final_summary.clone()));
    }

    // 3. Explicit user stop (not restart freeze).
    if outcome.stopped {
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::Stop,
            "task.stopped",
            BTreeMap::new(),
            |t| {
                if t.stage == TaskStage::Closed {
                    t.stage = TaskStage::Dispatching;
                }
            },
        ) {
            log_warn("turn_settlement stop rejected", err);
            return;
        }
        rt.offload_closed_task_best_effort(&task_id);
        return;
    }

    // 4. Pending human input / approval.
    if outcome.awaiting_human || latest.pending_ask.is_some() || latest.pending_approval.is_some() {
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::YieldWait,
            "task.waiting",
            BTreeMap::new(),
            |t| t.stage = TaskStage::WaitingUser,
        ) {
            log_warn("turn_settlement waiting rejected", err);
        }
        return;
    }

    // 5. Reached per-turn step cap without ending -> continue in next dispatch cycle.
    if outcome.hit_step_limit {
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::Resume,
            "task.queued",
            BTreeMap::from([("reason".to_string(), json!("continue_after_step_limit"))]),
            |t| t.stage = TaskStage::Dispatching,
        ) {
            log_warn("turn_settlement step_limit resume rejected", err);
            return;
        }
        rt.queue_notify.notify_one();
        return;
    }

    // 6. Empty / zero-progress turn MUST NOT falsely close as succeeded.
    let is_empty_exit = outcome.steps_executed == 0
        || (outcome.final_reply.trim().is_empty()
            && outcome.tool_calls_executed == 0
            && outcome.turn_end_status.is_none());
    if is_empty_exit {
        let next_retry = latest.retry_count.saturating_add(1);
        match mini_operators::eval_transient_retry(next_retry) {
            Ok(out) if out.action != RetryDecisionAction::QuarantineTask => {
                if let Err(err) = commit_transition_durable(
                    rt,
                    &mut latest,
                    TaskEvent::Resume,
                    "task.retry",
                    BTreeMap::from([
                        ("reason".to_string(), json!("empty_turn_output")),
                        ("attempt".to_string(), json!(next_retry)),
                    ]),
                    |t| {
                        t.retry_count = next_retry;
                        t.stage = TaskStage::Dispatching;
                    },
                ) {
                    log_warn("turn_settlement empty retry rejected", err);
                    return;
                }
                cooldowns
                    .lock()
                    .await
                    .insert(task_id.clone(), now_ms().saturating_add(5_000));
            }
            _ => {
                if let Err(err) = commit_transition_durable(
                    rt,
                    &mut latest,
                    TaskEvent::EscalateBlock,
                    "task.blocked",
                    BTreeMap::from([
                        ("reason".to_string(), json!("empty_turn_output")),
                        ("recoveryClass".to_string(), json!("recoverable_infra")),
                        ("retryable".to_string(), json!(true)),
                    ]),
                    |t| {
                        t.retry_count = next_retry;
                        t.stage = TaskStage::BlockedEscalated;
                        t.last_error = Some(TaskErrorInfo {
                            code: "empty_turn_output".to_string(),
                            message: "repeated empty turn output without progress".to_string(),
                            retryable: true,
                            recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
                            extra: BTreeMap::new(),
                        });
                    },
                ) {
                    log_warn("turn_settlement empty escalate rejected", err);
                    return;
                }
            }
        }
        rt.queue_notify.notify_one();
        return;
    }

    // Substantive progress resets transient retry counter so prior hiccups never accumulate.
    latest.retry_count = 0;

    // 6b. In-flight descendant guard: never let a leader or sub-leader move to
    // `ReadyForReview` or close `Succeeded` while any child/grandchild is still in-flight.
    let inflight_children =
        crate::task_lifecycle::collect_inflight_descendants(&rt.store.snapshot().tasks, &task_id);
    if !inflight_children.is_empty() {
        let count = inflight_children.len();
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::YieldWait,
            "task.waiting",
            BTreeMap::from([
                ("reason".to_string(), json!("waiting_children")),
                ("activeChildCount".to_string(), json!(count)),
                ("activeChildren".to_string(), json!(inflight_children)),
            ]),
            |t| {
                t.stage = TaskStage::WaitingUser;
                t.extra
                    .insert("waitingReason".to_string(), json!("waiting_children"));
                t.extra.insert("activeChildCount".to_string(), json!(count));
                t.extra.insert(
                    "waitDetail".to_string(),
                    json!(format!("等待 {count} 个子任务完成")),
                );
            },
        ) {
            log_warn("turn_settlement waiting_children rejected", err);
        }
        return;
    }

    // 7. Explicit `turn.end` status handling:
    // - Workers/non-leaders CANNOT unilaterally mark a task `Blocked` or `Failed`: reporting
    //   `blocked` / `blocked_candidate` / `needs_human` / `paused` / `failed` / `error` submits
    //   a `blocked_candidate` handoff and posts `@<leader>` (`kind = "blocker"`) on the board so
    //   the leader decides whether to handle internally or call `ask.user`.
    // - Top-level leaders never turn `turn.end` into agent-judged `Blocked` or `Failed`; semantic
    //   success/failure of final execution is judged by the human.
    let end_st = outcome.turn_end_status.as_deref().unwrap_or("");
    let is_blocked_candidate_report = appsdk_table_engine::find_rule(
        crate::g15_tables::BLOCKED_CANDIDATE_STATUS_TABLE,
        |r| {
            if r.is_prefix {
                end_st.starts_with(r.pattern)
            } else {
                end_st == r.pattern
            }
        },
    )
    .ok()
    .flatten()
    .is_some_and(|r| r.escalates_to_leader);
    if is_blocked_candidate_report {
        let has_parent = latest
            .parent_task_id
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let leader_opt = resolve_leader_agent_key(rt, &latest);
        if has_parent {
            let leader_key = leader_opt
                .unwrap_or_else(|| top_level_leader_for_project(latest.project_id.as_deref()));
            if let Err(err) = commit_transition_durable(
                rt,
                &mut latest,
                TaskEvent::SubmitReview,
                "task.handoff",
                BTreeMap::from([
                    ("stage".to_string(), json!("ready_for_review")),
                    ("outcome".to_string(), json!("blocked_candidate")),
                    ("reportedStatus".to_string(), json!(end_st)),
                    ("leaderAgentKey".to_string(), json!(leader_key)),
                    ("reason".to_string(), json!(final_summary)),
                ]),
                |t| {
                    t.stage = TaskStage::ReadyForReview;
                    t.last_error = None;
                    t.extra
                        .insert("outcome".to_string(), json!("blocked_candidate"));
                    t.extra.insert(
                        "blockedCandidate".to_string(),
                        json!({
                            "reportedStatus": end_st,
                            "leaderAgentKey": leader_key,
                            "summary": final_summary,
                        }),
                    );
                },
            ) {
                log_warn("turn_settlement blocked_candidate submit_review rejected", err);
                return;
            }
            post_blocked_candidate_to_leader(rt, &latest, &leader_key, end_st, &final_summary);
            let handoff_text =
                format!("@{leader_key} [blocked_candidate] (reported={end_st})\n{final_summary}");
            rt.handoff_completed_child_to_parent(&latest, "blocked_candidate", &handoff_text);
            rt.queue_notify.notify_one();
            return;
        }
        if let Some(leader_key) = leader_opt {
            latest.last_error = None;
            latest
                .extra
                .insert("outcome".to_string(), json!("blocked_candidate"));
            latest.extra.insert(
                "blockedCandidate".to_string(),
                json!({
                    "reportedStatus": end_st,
                    "leaderAgentKey": leader_key,
                    "summary": final_summary,
                }),
            );
            if let Err(err) = rt.store.append_journal_entry(
                &task_id,
                "task.handoff",
                BTreeMap::from([
                    ("outcome".to_string(), json!("blocked_candidate")),
                    ("leaderAgentKey".to_string(), json!(leader_key)),
                    ("reportedStatus".to_string(), json!(end_st)),
                    ("reason".to_string(), json!(final_summary)),
                ]),
            ) {
                log_warn("turn_settlement append blocked_candidate handoff", err);
            }
            post_blocked_candidate_to_leader(rt, &latest, &leader_key, end_st, &final_summary);
        } else {
            latest.last_error = None;
            latest
                .extra
                .insert("reportedTurnEndStatus".to_string(), json!(end_st));
        }
    }

    let is_clean_complete = is_blocked_candidate_report
        || end_st.is_empty()
        || mini_config::is_terminal_complete_turn_end_status(end_st);
    if !is_clean_complete {
        if latest
            .parent_task_id
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            if let Err(err) = commit_transition_durable(
                rt,
                &mut latest,
                TaskEvent::SubmitReview,
                "task.handoff",
                BTreeMap::from([
                    ("stage".to_string(), json!("ready_for_review")),
                    ("outcome".to_string(), json!(end_st)),
                    ("reason".to_string(), json!(final_summary)),
                ]),
                |t| {
                    t.stage = TaskStage::ReadyForReview;
                    t.last_error = None;
                    t.extra.insert("outcome".to_string(), json!(end_st));
                },
            ) {
                log_warn("turn_settlement child submit_review rejected", err);
                return;
            }
            rt.handoff_completed_child_to_parent(&latest, end_st, &final_summary);
            rt.queue_notify.notify_one();
            return;
        }
        let wait_detail = crate::turn_telemetry::truncate_chars(&final_summary, 200);
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::YieldWait,
            "task.waiting",
            BTreeMap::from([
                ("reason".to_string(), json!(end_st)),
                ("waitDetail".to_string(), json!(wait_detail)),
            ]),
            |t| {
                t.stage = TaskStage::WaitingUser;
                t.extra.insert("waitingReason".to_string(), json!(end_st));
                t.extra.insert("waitDetail".to_string(), json!(wait_detail));
                t.extra.remove("lastWatchdogWakeReason");
            },
        ) {
            log_warn("turn_settlement non-clean wait rejected", err);
        }
        return;
    }

    // 8. Live dependency guards: never close while children, timers, or exec jobs are active.
    let blocking_children =
        crate::task_lifecycle::collect_blocking_descendants(&rt.store.snapshot().tasks, &task_id);
    let has_live_children = !blocking_children.is_empty();
    let has_pending_timer = load_pending_timer_task_ids(&rt.store).contains(&task_id);
    let has_exec_job = has_running_exec_job(rt, &task_id);
    if has_live_children || has_pending_timer || has_exec_job {
        let count = blocking_children.len();
        let reason = if has_live_children {
            "waiting_children"
        } else if has_pending_timer {
            "waiting_timer"
        } else {
            "waiting_managed_exec"
        };
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::YieldWait,
            "task.waiting",
            BTreeMap::from([("reason".to_string(), json!(reason))]),
            |t| {
                if has_live_children {
                    t.extra
                        .insert("waitingReason".to_string(), json!("waiting_children"));
                    t.extra.insert("activeChildCount".to_string(), json!(count));
                    t.extra.insert(
                        "waitDetail".to_string(),
                        json!(format!("等待 {count} 个子任务完成")),
                    );
                }
                t.stage = TaskStage::WaitingUser;
            },
        ) {
            log_warn("turn_settlement dep_guard wait rejected", err);
        }
        return;
    }

    // 9. Guard against closing a handed_off task on a zero-action watchdog poll echo.
    let woken_by_handoff_poll = latest
        .extra
        .get("lastWatchdogWakeReason")
        .and_then(Value::as_str)
        == Some("reconcile_handed_off_check");
    if woken_by_handoff_poll && outcome.turn_end_status.is_none() && outcome.tool_calls_executed == 0
    {
        let kept_reason = latest
            .extra
            .get("waitingReason")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("handed_off")
            .to_string();
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::YieldWait,
            "task.waiting",
            BTreeMap::from([("reason".to_string(), json!(kept_reason))]),
            |t| {
                t.stage = TaskStage::WaitingUser;
                t.extra
                    .insert("waitingReason".to_string(), json!(kept_reason));
                t.extra.remove("lastWatchdogWakeReason");
            },
        ) {
            log_warn("turn_settlement handoff poll keep-waiting rejected", err);
        }
        return;
    }

    // 10. Substantive clean completion.
    if latest.extra.get("waitingReason").and_then(Value::as_str) == Some("waiting_children") {
        latest.extra.remove("waitDetail");
    }
    latest.extra.remove("waitingReason");
    latest.extra.remove("activeChildCount");
    latest.extra.remove("lastWatchdogWakeReason");
    rt.store.update_task_in_memory(latest.clone());
    let parked_for_verifier = if !is_blocked_candidate_report {
        crate::swarm_closure::settle_swarm_completion_and_receipt(rt, &latest, &final_summary)
    } else {
        false
    };
    if let Some(refreshed) = rt.store.snapshot().tasks.get(&task_id).cloned() {
        latest = refreshed;
    }
    if parked_for_verifier {
        let awaiting_verifier = latest
            .extra
            .get("awaitingVerifier")
            .cloned()
            .unwrap_or(Value::Null);
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::SubmitReview,
            "task.handoff",
            BTreeMap::from([
                ("stage".to_string(), json!("ready_for_review")),
                ("outcome".to_string(), json!("awaiting_verifier")),
                ("awaitingVerifier".to_string(), awaiting_verifier),
                ("reason".to_string(), json!(final_summary)),
            ]),
            |t| t.stage = TaskStage::ReadyForReview,
        ) {
            log_warn("turn_settlement verifier park rejected", err);
            return;
        }
        rt.queue_notify.notify_one();
        return;
    }
    if let Err(err) = commit_transition_durable(
        rt,
        &mut latest,
        TaskEvent::Complete,
        "task.closed",
        BTreeMap::from([("outcome".to_string(), json!("succeeded"))]),
        |t| t.stage = TaskStage::Closed,
    ) {
        log_warn("turn_settlement complete rejected", err);
        return;
    }
    rt.handoff_completed_child_to_parent(&latest, "succeeded", &final_summary);
    let settled_children =
        crate::task_lifecycle::settle_ready_for_review_children_on_parent_close(rt, &task_id);
    if !settled_children.is_empty() {
        rt.sync_active_tasks_index();
    }
    rt.offload_closed_task_best_effort(&task_id);
    rt.queue_notify.notify_one();
}

/// Settle a failed turn with bounded transient backoff; never mutates state during restart freeze.
pub async fn settle_dispatched_turn_err(
    rt: &MiniRuntime,
    original_task: TaskSnapshot,
    err_code: &str,
    err_message: &str,
    cooldowns: &Mutex<BTreeMap<String, u64>>,
) {
    if rt.restarting_freeze.load(Ordering::SeqCst) {
        return;
    }
    let task_id = original_task.task_id.clone();
    log_warn(&format!("queue_pump task {task_id} failed"), err_message);
    let mut latest = rt
        .store
        .snapshot()
        .tasks
        .get(&task_id)
        .cloned()
        .unwrap_or(original_task);
    // Respect explicit transitions (`stop`, `close`, `handoff`) that occurred mid-flight.
    if latest.status != TaskStatus::Running {
        return;
    }
    latest.retry_count = latest.retry_count.saturating_add(1);
    latest.updated_at = now_rfc3339();
    latest.last_error = Some(TaskErrorInfo {
        code: err_code.to_string(),
        message: err_message.to_string(),
        retryable: true,
        recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
        extra: BTreeMap::new(),
    });
    let retry_plan = match mini_operators::eval_transient_retry(latest.retry_count) {
        Ok(out) if out.action != RetryDecisionAction::QuarantineTask => Some(out),
        _ => None,
    };
    if let Some(out) = retry_plan {
        let delay_ms = (out.delay_ms.saturating_mul(2)).clamp(5_000, 30_000);
        let action_str = match out.action {
            RetryDecisionAction::FailoverBackend => "failover_backend",
            _ => "retry_same_backend",
        };
        let attempt = latest.retry_count;
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::Resume,
            "task.retry",
            BTreeMap::from([
                ("attempt".to_string(), json!(attempt)),
                ("maxRetries".to_string(), json!(10)),
                ("delayMs".to_string(), json!(delay_ms)),
                ("action".to_string(), json!(action_str)),
                ("error".to_string(), json!(err_message)),
            ]),
            |t| t.stage = TaskStage::Dispatching,
        ) {
            log_warn("turn_settlement error retry rejected", err);
            return;
        }
        cooldowns
            .lock()
            .await
            .insert(task_id.clone(), now_ms().saturating_add(delay_ms));
        let scope = EventScope::from_project_agent(
            latest.project_id.as_deref(),
            Some(&latest.current_owner),
        );
        if let Err(pub_err) = rt.sse.publish(
            "task.retry",
            scope,
            &json!({
                "taskId": task_id,
                "attempt": latest.retry_count,
                "maxRetries": 10,
                "delayMs": delay_ms,
                "action": action_str,
                "error": err_message,
            }),
        ) {
            log_warn("publish queue_pump task.retry sse", pub_err);
        }
    } else {
        cooldowns.lock().await.remove(&task_id);
        if let Err(err) = commit_transition_durable(
            rt,
            &mut latest,
            TaskEvent::EscalateBlock,
            "task.blocked",
            BTreeMap::from([
                ("reason".to_string(), json!(err_message)),
                ("recoveryClass".to_string(), json!("recoverable_infra")),
                ("retryable".to_string(), json!(true)),
            ]),
            |t| t.stage = TaskStage::BlockedEscalated,
        ) {
            log_warn("turn_settlement error escalate rejected", err);
            return;
        }
        if latest
            .parent_task_id
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            let leader_key = resolve_leader_agent_key(rt, &latest)
                .unwrap_or_else(|| top_level_leader_for_project(latest.project_id.as_deref()));
            post_blocked_candidate_to_leader(rt, &latest, &leader_key, "retry_exhausted", err_message);
            let msg = format!("@{leader_key} [blocked_exhausted] {err_message}");
            rt.handoff_completed_child_to_parent(&latest, "blocked_exhausted", &msg);
            rt.queue_notify.notify_one();
            return;
        }
    }
    rt.queue_notify.notify_one();
}

/// Wait until a task watch channel receives `Stop` or `Freeze`.
/// Never wakes on `Steer` or channel closure so active turns are not spuriously aborted.
pub(crate) async fn wait_for_stop_or_freeze(
    rx: &mut tokio::sync::watch::Receiver<crate::scheduler::TaskSignal>,
) {
    use crate::scheduler::TaskSignal;
    loop {
        if matches!(*rx.borrow(), TaskSignal::Stop(_) | TaskSignal::Freeze) {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Classify a `Stop`/`Freeze` interruption without marking restart freezes as stopped.
pub(crate) fn handle_interrupt_signal(
    rt: &MiniRuntime,
    task_id: &str,
    step: usize,
    sig_rx: &tokio::sync::watch::Receiver<crate::scheduler::TaskSignal>,
    frozen_for_restart: &mut bool,
    stopped: &mut bool,
    compacted_cp_id: &mut Option<String>,
) {
    use crate::scheduler::TaskSignal;
    match sig_rx.borrow().clone() {
        TaskSignal::Freeze => *frozen_for_restart = true,
        TaskSignal::Stop(reason) => {
            if rt.restarting_freeze.load(Ordering::SeqCst) {
                *frozen_for_restart = true;
            } else {
                *stopped = true;
                *compacted_cp_id = crate::context_assembly::commit_fold_checkpoint(
                    rt,
                    task_id,
                    &format!("stopped: {reason}"),
                    step as u64,
                );
            }
        }
        TaskSignal::None | TaskSignal::Steer(_) => {
            if rt.restarting_freeze.load(Ordering::SeqCst) {
                *frozen_for_restart = true;
            }
        }
    }
}
