use std::sync::Arc;
use super::*;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::fsm::{
    evaluate_active_turn_timeout, evaluate_deadline_guard, evaluate_unresolved_wait_guard,
    ActiveTurnTimeoutDisposition, ActiveTurnTimeoutFacts, DeadlineGuardAction,
    DeadlineGuardFacts, DeadlineGuardKind, UnresolvedWaitFacts,
};

impl KernelRuntime {
    /// Deterministic deadline guard. It never guesses progress, re-enqueues
    /// stalled tasks, or emits recovery prompts. It only enforces finite
    /// fail-fast deadlines and explicit two-stage human-wait escalation.
    pub fn enforce_deterministic_deadlines_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.read_scheduler().startup_inference_gate.paused {
            return Vec::new();
        }
        let mut acted = Vec::new();
        self.enforce_active_turn_hard_timeouts_at(now, &mut acted);
        self.enforce_ready_for_review_timeouts_at(now, &mut acted);
        self.notify_pending_human_approvals_at(&mut acted);
        self.enforce_human_wait_timeouts_at(now, &mut acted);
        self.enforce_unresolved_wait_timeouts_at(now, &mut acted);
        if !acted.is_empty() {
            self.persist_watchdog_woken_state();
        }
        acted
    }

    /// Read-only diagnostic for explicit patrol reports. Unlike the legacy
    /// `inspect_task_anomalies` sweep, this never wakes, closes, re-enqueues,
    /// or mutates any task or ledger.
    pub fn diagnose_task_anomalies_readonly(&self) -> Value {
        let st = self.read_scheduler();
        let mut live = 0usize;
        let mut inactive_running = Vec::new();
        let mut ready_for_review = Vec::new();
        let mut waiting = Vec::new();
        for t in st.tasks.values() {
            if t.archived || t.stage == Some(TaskStage::Closed) || t.status.is_terminal() {
                continue;
            }
            live += 1;
            let is_active = st.active.contains(&t.task_id);
            let is_queued = st.queue.iter().any(|id| id == &t.task_id);
            if t.status == TaskStatus::Running && !is_active && !is_queued {
                inactive_running.push(json!({
                    "taskId": t.task_id,
                    "updatedAt": t.updated_at,
                }));
            }
            if t.status == TaskStatus::ReadyForReview {
                ready_for_review.push(json!({
                    "taskId": t.task_id,
                    "updatedAt": t.updated_at,
                    "owner": t.current_owner,
                }));
            }
            if matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked) {
                waiting.push(json!({
                    "taskId": t.task_id,
                    "status": t.status,
                    "stage": t.stage,
                    "requiresHuman": t.pending_approval.as_ref().is_some_and(|a| a.requires_human),
                    "updatedAt": t.updated_at,
                }));
            }
        }
        json!({
            "readonly": true,
            "activeCount": st.active.len(),
            "liveCount": live,
            "inactiveRunning": inactive_running,
            "readyForReview": ready_for_review,
            "waiting": waiting,
            "deadlineGuard": {
                "turnHardTimeoutSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_TURN_HARD_TIMEOUT_SECS"),
                "turnAbsoluteMaxSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_TURN_ABSOLUTE_MAX_SECS"),
                "readyForReviewTimeoutSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_READY_FOR_REVIEW_TIMEOUT_SECS"),
                "humanWaitFirstTimeoutSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_HUMAN_WAIT_CEO_TIMEOUT_SECS"),
                "humanWaitSecondTimeoutSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS"),
            }
        })
    }

    fn enforce_active_turn_hard_timeouts_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
        acted: &mut Vec<String>,
    ) {
        let inactivity_limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_TURN_HARD_TIMEOUT_SECS",
        );
        let absolute_limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_TURN_ABSOLUTE_MAX_SECS",
        );
        // Snapshot `last_activity_at` before taking `write_scheduler()` to keep lock ordering acyclic.
        let last_progress_by_task: HashMap<String, chrono::DateTime<chrono::Utc>> = {
            let stats_map = self.task_live_stats.read().unwrap_or_else(|e| e.into_inner());
            stats_map
                .iter()
                .filter_map(|(tid, ls)| {
                    let raw = ls.last_activity_at.as_deref()?;
                    let dt = chrono::DateTime::parse_from_rfc3339(raw)
                        .ok()?
                        .with_timezone(&chrono::Utc);
                    Some((tid.clone(), dt))
                })
                .collect()
        };
        let candidates: Vec<(String, u64, ActiveTurnTimeoutDisposition, u64, u64)> = {
            let mut st = self.write_scheduler();
            let active_ids: Vec<String> = st.active.iter().cloned().collect();
            let mut jobs = Vec::new();
            for tid in active_ids {
                let Some(snap) = st.tasks.get(&tid) else {
                    st.active_started_at.remove(&tid);
                    continue;
                };
                if snap.archived
                    || snap.stage == Some(TaskStage::Closed)
                    || snap.status != TaskStatus::Running
                {
                    continue;
                }
                let epoch = snap.owner_epoch;
                let started = st
                    .active_started_at
                    .entry(tid.clone())
                    .or_insert(now)
                    .to_owned();
                let effective_anchor = last_progress_by_task
                    .get(&tid)
                    .copied()
                    .filter(|ts| *ts >= started)
                    .unwrap_or(started);
                let idle_elapsed = now
                    .signed_duration_since(effective_anchor)
                    .num_seconds()
                    .max(0) as u64;
                let total_elapsed = now
                    .signed_duration_since(started)
                    .num_seconds()
                    .max(0) as u64;
                let disposition = evaluate_active_turn_timeout(ActiveTurnTimeoutFacts {
                    inactivity_elapsed_secs: idle_elapsed,
                    inactivity_limit_secs: inactivity_limit,
                    total_elapsed_secs: total_elapsed,
                    absolute_limit_secs: absolute_limit,
                });
                if disposition != ActiveTurnTimeoutDisposition::KeepRunning {
                    jobs.push((tid, epoch, disposition, idle_elapsed, total_elapsed));
                }
            }
            jobs
        };
        for (tid, epoch, disposition, idle_elapsed, total_elapsed) in candidates {
            let message = match disposition {
                ActiveTurnTimeoutDisposition::FailInactivityTimeout => format!(
                    "任务连续无真实进展超过静默超时上限 {inactivity_limit} 秒（实际静默 {idle_elapsed} 秒，本轮总耗时 {total_elapsed} 秒），已确定性失败并释放运行槽位；不会后台重试或伪造成功。"
                ),
                ActiveTurnTimeoutDisposition::FailAbsoluteTurnCeiling => format!(
                    "任务运行轮次超过绝对时长上限 {absolute_limit} 秒（实际总耗时 {total_elapsed} 秒，距上次进展 {idle_elapsed} 秒），已确定性失败并释放运行槽位；不会后台重试或伪造成功。"
                ),
                ActiveTurnTimeoutDisposition::KeepRunning => continue,
            };
            let data = BTreeMap::from([
                ("code".into(), Value::String("turn_hard_timeout".into())),
                ("message".into(), Value::String(message.clone())),
                ("reason".into(), Value::String("turn_hard_timeout".into())),
            ]);
            match self
                .store
                .cas_task_transition(&tid, epoch, "task.failed", |_, _| data)
            {
                Ok((_entry, failed)) => {
                    let abort_tx = {
                        let mut st = self.write_scheduler();
                        let mut mailbox = self.write_mailbox();
                        st.tasks.insert(tid.clone(), Arc::new(failed.clone()));
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, &tid);
                        st.active.remove(&tid);
                        st.active_started_at.remove(&tid);
                        st.done_notifies.remove(&tid);
                        st.abort_txs.remove(&tid)
                    };
                    if let Some(tx) = abort_tx {
                        if let Err(_closed) = tx.send(true) {}
                    }
                    self.reconcile_plan_steps_on_terminal(&tid, "failed");
                    self.broadcast_update(
                        "task.updated",
                        json!({
                            "taskId": tid,
                            "status": "failed",
                            "reason": "turn_hard_timeout",
                        }),
                    );
                    self.cascade_stop_live_descendants_on_parent_death(
                        &tid,
                        TaskStatus::Failed,
                        false,
                        "turn_hard_timeout",
                    );
                    self.dispatch_table_driven_outcome_notification(&failed);
                    self.notify_dag_reevaluation(&tid, "task_hard_timeout");
                    if let Err(err) = self.wake_dependency_dependents(&tid) {
                        eprintln!("[ha-runtime][wake] wake_dependency_dependents(tid={tid}) failed: {err}");
                    }
                    if let Some(pid) = failed.parent_task_id.as_deref() {
                        self.flush_parent_coalesced_wake_if_last_child(pid);
                    }
                    acted.push(tid);
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][deadline] failed to persist hard timeout failure for {tid}: {err}"
                    );
                }
            }
        }
    }

    fn enforce_ready_for_review_timeouts_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
        acted: &mut Vec<String>,
    ) {
        let limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_READY_FOR_REVIEW_TIMEOUT_SECS",
        );
        let candidates: Vec<(TaskSnapshot, i64)> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && !t.is_design_member()
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::ReadyForReview
                        && !st.active.contains(&t.task_id)
                        && !st.queue.iter().any(|id| id == &t.task_id)
                })
                .filter_map(|t| {
                    let updated = chrono::DateTime::parse_from_rfc3339(&t.updated_at)
                        .ok()?
                        .with_timezone(&chrono::Utc);
                    let elapsed = now.signed_duration_since(updated).num_seconds().max(0) as u64;
                    let parent_is_busy = t.parent_task_id.as_deref().is_some_and(|pid| {
                        st.tasks.get(pid).is_some_and(|parent| {
                            !parent.archived
                                && parent.stage != Some(TaskStage::Closed)
                                && (matches!(
                                    parent.status,
                                    TaskStatus::Running
                                        | TaskStatus::Queued
                                        | TaskStatus::Blocked
                                        | TaskStatus::Waiting
                                ) || parent.stage == Some(TaskStage::WaitingUser)
                                    || st.active.contains(pid)
                                    || st.queue.iter().any(|id| id == pid))
                        })
                    });
                    let kind = if parent_is_busy {
                        DeadlineGuardKind::ReadyForReviewParentBusy
                    } else {
                        DeadlineGuardKind::ReadyForReview
                    };
                    let action = evaluate_deadline_guard(DeadlineGuardFacts {
                        kind,
                        threshold_reached: elapsed >= limit,
                        escalation_stage: 0,
                    });
                    (action == DeadlineGuardAction::FailReadyForReviewTimeout)
                        .then_some((t.as_ref().clone(), elapsed as i64))
                })
                .collect()
        };
        for (snap, elapsed) in candidates {
            let tid = snap.task_id.clone();
            let marker = format!("rfr-timeout:{}:{}", tid, snap.owner_epoch);
            {
                let mut st = self.write_patrol();
                if st.patrol_woken_parents.contains_key(&marker) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(marker.clone(), format!("failed:{}", now.timestamp()));
            }
            let summary = format!(
                "待验收超过 {limit} 秒仍未收口（实际 {elapsed} 秒），自动显式收敛为 failed（rejected），未伪造成功。"
            );
            if let Err(err) = commit_checkpoint(
                &self.store,
                &tid,
                CommitCheckpointInput {
                    outcome: "failed".into(),
                    summary: summary.clone(),
                    turn_count: snap.turn_count,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some("待验收超时确定性失败收口".into()),
                        result: Some(summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            ) {
                eprintln!(
                    "[ha-runtime][deadline] failed to persist RFR timeout checkpoint for {tid}: {err}"
                );
                self.write_patrol()
                    .patrol_woken_parents
                    .remove(&marker);
                continue;
            }
            match ha_operators::task_ops::task_close_with_delivery_op(
                &self.store,
                &tid,
                "admin",
                &[],
                "failed",
                Some(&summary),
                Some(ha_types::DeliveryOutcome::Rejected),
            ) {
                Ok(closed) => {
                    {
                        let mut st = self.write_scheduler();
                        let mut mailbox = self.write_mailbox();
                        let mut patrol = self.write_patrol();
                        st.tasks.insert(tid.clone(), Arc::new(closed.clone()));
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, &tid);
                        st.active.remove(&tid);
                        st.active_started_at.remove(&tid);
                        st.abort_txs.remove(&tid);
                        patrol.patrol_woken_parents.remove(&marker);
                    }
                    self.broadcast_update(
                        "task.updated",
                        json!({
                            "taskId": tid,
                            "status": "failed",
                            "stage": "closed",
                            "reviewAcceptanceTimeout": true,
                        }),
                    );
                    self.dispatch_table_driven_outcome_notification(&closed);
                    self.notify_dag_reevaluation(&tid, "review_acceptance_timeout");
                    if let Err(err) = self.wake_dependency_dependents(&tid) {
                        eprintln!("[ha-runtime][wake] wake_dependency_dependents(tid={tid}) failed: {err}");
                    }
                    if let Some(pid) = closed.parent_task_id.as_deref() {
                        self.flush_parent_coalesced_wake_if_last_child(pid);
                    }
                    acted.push(tid);
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][deadline] failed to close timed-out ReadyForReview task {tid}: {err}"
                    );
                    self.write_patrol()
                        .patrol_woken_parents
                        .remove(&marker);
                }
            }
        }
    }

    fn enforce_unresolved_wait_timeouts_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
        acted: &mut Vec<String>,
    ) {
        let limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_TURN_HARD_TIMEOUT_SECS",
        );
        let ticket_idx = self.load_ticket_ledger_index();
        let candidates: Vec<(
            TaskSnapshot,
            DeadlineGuardAction,
            i64,
            crate::review_gate::InflightWaitCounts,
        )> = {
            let st = self.read_scheduler();
            let mailbox = self.read_mailbox();
            let exec_pool = self.read_exec_pool();
            let mut out = Vec::new();
            for snap in st.tasks.values() {
                let approval_opt = snap.pending_approval.as_ref();
                let anchor_raw = approval_opt
                    .map(|a| a.created_at.as_str())
                    .unwrap_or(snap.updated_at.as_str());
                let Ok(mut anchor) = chrono::DateTime::parse_from_rfc3339(anchor_raw) else {
                    continue;
                };
                if approval_opt.is_none() {
                    for child in st
                        .tasks
                        .values()
                        .filter(|c| c.parent_task_id.as_deref() == Some(snap.task_id.as_str()))
                    {
                        if let Ok(child_ts) = chrono::DateTime::parse_from_rfc3339(&child.updated_at)
                        {
                            if child_ts.with_timezone(&chrono::Utc)
                                > anchor.with_timezone(&chrono::Utc)
                            {
                                anchor = child_ts;
                            }
                        }
                    }
                }
                let elapsed = now
                    .signed_duration_since(anchor.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0) as u64;
                let wait_counts =
                    Self::inflight_wait_counts_in_state(&st, &exec_pool, &ticket_idx, &snap.task_id);
                let is_human_wait = ha_operators::fsm::deadline_guard_op::has_human_wait_artifact(
                    approval_opt.is_some_and(|a| a.requires_human),
                    snap.pending_ask.is_some(),
                    snap.waiting_question.is_some(),
                );
                let corrupted_waiting_user =
                    ha_operators::fsm::deadline_guard_op::is_corrupted_waiting_user(
                        snap.status == TaskStatus::Waiting,
                        snap.stage == Some(TaskStage::WaitingUser),
                        is_human_wait,
                        approval_opt.is_some(),
                    );
                let is_interactive_root = snap.status == TaskStatus::Waiting
                    && snap.parent_task_id.is_none()
                    && snap
                        .agent_key
                        .as_deref()
                        .is_some_and(ha_types::is_user_facing_agent_key);
                let facts = UnresolvedWaitFacts {
                    is_waiting_or_blocked: matches!(
                        snap.status,
                        TaskStatus::Waiting | TaskStatus::Blocked
                    ),
                    is_active_or_scheduled: st.active.contains(&snap.task_id)
                        || st.queue.iter().any(|id| id == &snap.task_id)
                        || st.pending_requeue.contains(&snap.task_id)
                        || mailbox.pending_coalesced_wakes.contains_key(&snap.task_id)
                        || mailbox.pending_wave_wake_parents.contains(&snap.task_id),
                    is_paused_or_closed_or_design: snap.archived
                        || snap.is_design_member()
                        || snap.stage == Some(TaskStage::Closed)
                        || Self::is_task_inference_paused_in_state(&st, snap),
                    is_human_wait,
                    is_interactive_user_session: is_interactive_root && !corrupted_waiting_user,
                    has_internal_approval: approval_opt.is_some(),
                    is_user_root: snap.parent_task_id.is_none()
                        && snap.creator_id.as_deref() == Some("user"),
                    has_live_descendants: wait_counts.live_descendants > 0,
                    has_live_delegated_peers: wait_counts.live_delegated_peers > 0,
                    has_live_outgoing_tickets: wait_counts.live_outgoing_tickets > 0,
                    has_pending_timers: wait_counts.pending_timers > 0,
                    has_pending_managed_execs: wait_counts.pending_managed_execs > 0,
                };
                let action = evaluate_unresolved_wait_guard(facts, elapsed >= limit);
                if matches!(
                    action,
                    DeadlineGuardAction::FailInternalApprovalTimeout
                        | DeadlineGuardAction::EscalateInternalApprovalToHuman
                        | DeadlineGuardAction::FailOrphanedWaitTimeout
                ) {
                    out.push((snap.as_ref().clone(), action, elapsed as i64, wait_counts));
                }
            }
            out
        };
        for (snap, action, elapsed, wait_counts) in candidates {
            let tid = snap.task_id.clone();
            if action == DeadlineGuardAction::EscalateInternalApprovalToHuman {
                let Some(mut ap) = snap.pending_approval.clone() else {
                    continue;
                };
                const ESCALATION_PREFIX: &str = "[内部协调超时转人工] ";
                if !ap.reason.starts_with(ESCALATION_PREFIX) {
                    ap.reason = format!("{ESCALATION_PREFIX}{}", ap.reason);
                }
                ap.requires_human = true;
                ap.current_approver = "human".to_string();
                let mut m = BTreeMap::new();
                m.insert("reason".into(), Value::String(ap.reason.clone()));
                m.insert("question".into(), Value::String(ap.reason.clone()));
                m.insert("proxyAgent".into(), Value::String("human".into()));
                m.insert(
                    "askedBy".into(),
                    Value::String(ap.requested_by.clone()),
                );
                if let Some(pa) = snap.pending_ask.as_ref() {
                    if !pa.options.is_empty() {
                        let opt_vals: Vec<Value> = pa
                            .options
                            .iter()
                            .map(|o| json!({ "label": o.label }))
                            .collect();
                        m.insert("options".into(), Value::Array(opt_vals));
                    }
                }
                if let Ok(v) = serde_json::to_value(&ap) {
                    m.insert("approval".into(), v);
                }
                if let Err(err) = self
                    .store
                    .append(&self.store.journal_path(&tid), "task.blocked", m)
                {
                    eprintln!(
                        "[ha-runtime][deadline] failed to escalate timed-out root internal approval {tid}: {err}"
                    );
                    continue;
                }
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                    self.write_scheduler().tasks.insert(tid.clone(), Arc::new(rebuilt));
                }
                let notice = format!(
                    "任务「{}」（{tid}）的内部协调等待超过 {limit} 秒（实际 {elapsed} 秒）仍未收到回复，已自动转为人类审批，未将根任务判失败。原请示：{}",
                    snap.title, ap.reason
                );
                self.append_chat(
                    "assistant",
                    &notice,
                    snap.agent_key.as_deref(),
                    Some(&tid),
                    &[],
                );
                self.broadcast_update(
                    "task.escalation",
                    json!({
                        "taskId": tid,
                        "currentApprover": "human",
                        "requiresHuman": true,
                        "internalApprovalTimeoutEscalated": true,
                        "approvalId": ap.approval_id,
                    }),
                );
                acted.push(tid);
                continue;
            }
            let (summary, reason) = match action {
                DeadlineGuardAction::FailInternalApprovalTimeout => (
                    format!(
                        "内部审批等待超过 {limit} 秒仍未裁决（实际 {elapsed} 秒），已确定性失败并交还父任务/发起者处理；不会后台循环唤醒审批人。"
                    ),
                    "internal_approval_timeout",
                ),
                _ => (
                    format!(
                        "任务处于等待/阻塞状态超过 {limit} 秒且不存在可等待的审批、提问、子任务、委托任务、外发工单、定时器或后台命令（实际 {elapsed} 秒；检查计数：descendants={}, delegatedPeers={}, outgoingTickets={}, timers={}, managedExecs={}），已确定性失败收口。",
                        wait_counts.live_descendants,
                        wait_counts.live_delegated_peers,
                        wait_counts.live_outgoing_tickets,
                        wait_counts.pending_timers,
                        wait_counts.pending_managed_execs,
                    ),
                    "orphaned_wait_timeout",
                ),
            };
            if let Err(err) = commit_checkpoint(
                &self.store,
                &tid,
                CommitCheckpointInput {
                    outcome: "failed".into(),
                    summary: summary.clone(),
                    turn_count: snap.turn_count,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some("等待超时确定性失败收口".into()),
                        result: Some(summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            ) {
                eprintln!(
                    "[ha-runtime][deadline] failed to persist wait timeout checkpoint for {tid}: {err}"
                );
                continue;
            }
            match ha_operators::task_ops::task_close_with_delivery_op(
                &self.store,
                &tid,
                "admin",
                &[],
                "failed",
                Some(&summary),
                Some(ha_types::DeliveryOutcome::Rejected),
            ) {
                Ok(closed) => {
                    {
                        let mut st = self.write_scheduler();
                        let mut mailbox = self.write_mailbox();
                        st.tasks.insert(tid.clone(), Arc::new(closed.clone()));
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, &tid);
                        st.active.remove(&tid);
                        st.active_started_at.remove(&tid);
                        st.abort_txs.remove(&tid);
                    }
                    self.broadcast_update(
                        "task.updated",
                        json!({
                            "taskId": tid,
                            "status": "failed",
                            "stage": "closed",
                            "deadlineTimeoutReason": reason,
                        }),
                    );
                    self.dispatch_table_driven_outcome_notification(&closed);
                    self.notify_dag_reevaluation(&tid, reason);
                    if let Err(err) = self.wake_dependency_dependents(&tid) {
                        eprintln!("[ha-runtime][wake] wake_dependency_dependents(tid={tid}) failed: {err}");
                    }
                    if let Some(pid) = closed.parent_task_id.as_deref() {
                        self.flush_parent_coalesced_wake_if_last_child(pid);
                    }
                    acted.push(tid);
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][deadline] failed to close timed-out waiting task {tid}: {err}"
                    );
                }
            }
        }
    }

    fn enforce_human_wait_timeouts_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
        acted: &mut Vec<String>,
    ) {
        let first_limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_HUMAN_WAIT_CEO_TIMEOUT_SECS",
        );
        let second_limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS",
        );
        #[derive(Clone)]
        struct HumanWaitCandidate {
            snap: TaskSnapshot,
            marker: String,
            stage: u8,
            idle_secs: i64,
            action: DeadlineGuardAction,
            has_blocked_capability: bool,
            approval_id: String,
            question: String,
            options: Vec<String>,
        }
        let candidates: Vec<HumanWaitCandidate> = {
            let st = self.read_scheduler();
            let patrol = self.read_patrol();
            let mut out = Vec::new();
            for snap in st.tasks.values() {
                if snap.archived
                    || snap.is_design_member()
                    || snap.stage == Some(TaskStage::Closed)
                    || !matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
                    || Self::is_task_inference_paused_in_state(&st, snap)
                {
                    continue;
                }
                let approval_opt = snap
                    .pending_approval
                    .as_ref()
                    .filter(|a| a.requires_human);
                let waiting_user = snap.pending_ask.is_some()
                    || snap.waiting_question.is_some();
                if approval_opt.is_none() && !waiting_user {
                    continue;
                }
                let anchor_raw = approval_opt
                    .map(|a| a.created_at.as_str())
                    .unwrap_or(snap.updated_at.as_str());
                let Ok(anchor) = chrono::DateTime::parse_from_rfc3339(anchor_raw) else {
                    continue;
                };
                let idle_secs = now
                    .signed_duration_since(anchor.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0);
                let marker = format!("human-wait-deadline:{}:{}", snap.task_id, snap.owner_epoch);
                let marker_raw = patrol.patrol_woken_parents.get(&marker).map(String::as_str);
                let (mut stage, last_ts) = marker_raw
                    .and_then(|raw| raw.split_once(':'))
                    .and_then(|(s, ts)| {
                        Some((s.parse::<u8>().ok()?, ts.parse::<i64>().ok()?))
                    })
                    .unwrap_or((0, 0));
                if stage > 2 {
                    stage = 2;
                }
                let elapsed_since_last = if stage == 1 {
                    (now.timestamp() - last_ts).max(0) as u64
                } else {
                    0
                };
                let threshold_reached = if stage == 0 {
                    idle_secs as u64 >= first_limit
                } else if stage == 1 {
                    elapsed_since_last >= second_limit
                } else {
                    false
                };
                let action = evaluate_deadline_guard(DeadlineGuardFacts {
                    kind: DeadlineGuardKind::HumanWait,
                    threshold_reached,
                    escalation_stage: stage,
                });
                if matches!(
                    action,
                    DeadlineGuardAction::EscalateHumanWaitFirst
                        | DeadlineGuardAction::EscalateHumanWaitSecond
                ) {
                    out.push(HumanWaitCandidate {
                        snap: snap.as_ref().clone(),
                        marker,
                        stage,
                        idle_secs,
                        action,
                        has_blocked_capability: approval_opt
                            .is_some_and(|a| a.blocked_capability.is_some()),
                        approval_id: approval_opt
                            .map(|a| a.approval_id.clone())
                            .unwrap_or_default(),
                        question: approval_opt
                            .map(|a| a.reason.clone())
                            .or_else(|| snap.waiting_question.clone())
                            .unwrap_or_else(|| "项目交互等待人类回复已超时".to_string()),
                        options: snap
                            .pending_ask
                            .as_ref()
                            .map(|pa| pa.options.iter().map(|o| o.label.clone()).collect())
                            .unwrap_or_default(),
                    });
                }
            }
            out
        };
        for c in candidates {
            let tid = c.snap.task_id.clone();
            let next_stage = c.stage.saturating_add(1);
            {
                let mut st = self.write_patrol();
                st.patrol_woken_parents
                    .insert(c.marker.clone(), format!("{next_stage}:{}", now.timestamp()));
            }
            let proj_id = c
                .snap
                .project_id
                .clone()
                .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
            let opts_line = if c.options.is_empty() {
                "批准 / 拒绝".to_string()
            } else {
                c.options.join(" / ")
            };
            let stage_label = if c.action == DeadlineGuardAction::EscalateHumanWaitSecond {
                "second_reminder"
            } else {
                "first_reminder"
            };
            let meta = self.qqbot_sender_meta_for(
                c.snap.agent_key.as_deref(),
                Some(&proj_id),
                Some(&tid),
            );
            let sender_header = format!("[{}]", meta.address.as_deref().unwrap_or(&proj_id));
            let text = human_approval_qq_text(
                &sender_header,
                "审批仍未处理",
                &c.snap.title,
                &tid,
                &c.question,
                &opts_line,
                c.has_blocked_capability,
                c.idle_secs,
            );
            self.spawn_qq_approval_notice(&tid, &c.approval_id, text, meta);
            self.broadcast_update(
                "task.human_wait_reminder",
                json!({
                    "taskId": tid,
                    "currentApprover": "human",
                    "stage": stage_label,
                    "approvalId": c.approval_id,
                    "channel": "qqbot",
                }),
            );
            acted.push(tid);
        }
    }

    fn notify_pending_human_approvals_at(
        self: &Arc<Self>,
        acted: &mut Vec<String>,
    ) {
        let now = chrono::Utc::now();
        let pending: Vec<(String, String, Option<String>, String, String, String, String, bool)> = {
            let tasks: Vec<Arc<TaskSnapshot>> = self.read_scheduler().tasks.values().cloned().collect();
            let mut st = self.write_patrol();
            let mut out = Vec::new();
            for snap in tasks.iter() {
                if snap.archived
                    || snap.is_design_member()
                    || snap.stage == Some(TaskStage::Closed)
                    || !matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
                {
                    continue;
                }
                let Some(ap) = snap
                    .pending_approval
                    .as_ref()
                    .filter(|a| a.requires_human && a.current_approver == "human")
                else {
                    continue;
                };
                let marker = format!("human-wait-notice:{}:{}", snap.task_id, ap.approval_id);
                if st.patrol_woken_parents.contains_key(&marker) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(marker, format!("notified:{}", now.timestamp()));
                let proj_id = snap
                    .project_id
                    .clone()
                    .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
                let question = if ap.reason.trim().is_empty() {
                    snap.waiting_question
                        .clone()
                        .unwrap_or_else(|| "需要你确认后才能继续".to_string())
                } else {
                    ap.reason.clone()
                };
                let opts = snap
                    .pending_ask
                    .as_ref()
                    .map(|pa| {
                        pa.options
                            .iter()
                            .map(|o| o.label.clone())
                            .collect::<Vec<_>>()
                            .join(" / ")
                    })
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "批准 / 拒绝".to_string());
                out.push((
                    snap.task_id.clone(),
                    ap.approval_id.clone(),
                    snap.agent_key.clone(),
                    proj_id,
                    snap.title.clone(),
                    question,
                    opts,
                    ap.blocked_capability.is_some(),
                ));
            }
            out
        };
        for (tid, approval_id, agent_key, proj_id, title, question, opts, has_blocked) in pending {
            let meta = self.qqbot_sender_meta_for(agent_key.as_deref(), Some(&proj_id), Some(&tid));
            let sender_header = format!("[{}]", meta.address.as_deref().unwrap_or(&proj_id));
            let text = human_approval_qq_text(
                &sender_header,
                "需要你审批",
                &title,
                &tid,
                &question,
                &opts,
                has_blocked,
                0,
            );
            self.spawn_qq_approval_notice(&tid, &approval_id, text, meta);
            self.broadcast_update(
                "task.human_approval_pending",
                json!({
                    "taskId": tid,
                    "approvalId": approval_id,
                    "currentApprover": "human",
                    "channel": "qqbot",
                }),
            );
            acted.push(tid);
        }
    }

    fn spawn_qq_approval_notice(
        self: &Arc<Self>,
        task_id: &str,
        approval_id: &str,
        text: String,
        meta: ha_types::QqbotOutboundSenderMeta,
    ) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let rt = Arc::clone(self);
        let tid = task_id.to_string();
        let aid = approval_id.to_string();
        handle.spawn(async move {
            match rt
                .qqbot_send_with_meta(Some(&text), None, None, None, Some(&meta))
                .await
            {
                Ok(_) => {
                    rt.broadcast_update(
                        "task.human_approval_qq_sent",
                        json!({
                            "taskId": tid,
                            "approvalId": aid,
                            "channel": "qqbot",
                            "delivered": true,
                        }),
                    );
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][deadline] direct qq approval notice failed for {tid}: {err}"
                    );
                }
            }
        });
    }
}

fn human_approval_qq_text(
    sender_header: &str,
    headline: &str,
    title: &str,
    task_id: &str,
    question: &str,
    options: &str,
    has_blocked_capability: bool,
    waited_secs: i64,
) -> String {
    let risk = if has_blocked_capability {
        "含受限高危能力"
    } else {
        "普通审批"
    };
    let waited = if waited_secs > 0 {
        format!(" · 已等待 {waited_secs} 秒")
    } else {
        String::new()
    };
    format!(
        "{sender_header} {headline} · 「{title}」\n问题：{question}\n选项：{options}\n类型：{risk}{waited}\n回复：直接引用本消息回复即可（或回复：批准 {task_id} / 拒绝 {task_id}；无需经过 CEO）"
    )
}

#[cfg(test)]
mod human_approval_qq_tests {
    use super::human_approval_qq_text;

    #[test]
    fn direct_qq_approval_text_has_task_question_and_reply_format() {
        let text = human_approval_qq_text(
            "[FIClash]",
            "需要你审批",
            "发布构建",
            "task-f813461f",
            "允许写入工作区？",
            "允许 / 拒绝",
            false,
            0,
        );
        assert!(text.starts_with("[FIClash] 需要你审批"));
        assert!(text.contains("问题：允许写入工作区？"));
        assert!(text.contains("直接引用本消息回复即可"));
        assert!(text.contains("批准 task-f813461f / 拒绝 task-f813461f"));
        assert!(text.contains("无需经过 CEO"));
        assert!(!text.contains("global:ceo"));
    }
}

#[cfg(test)]
mod active_turn_timeout_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{agent_key_for_project, ConsoleAgentRole};
    use std::path::PathBuf;

    fn make_running(label: &str) -> (PathBuf, Arc<KernelRuntime>, String) {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = base.join(format!(
            "active_turn_ut_{label}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws = dir.join("ws");
        ha_store::ensure_dir_exists(&ws).expect("create ws");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created_ws =
            rt.create_workspace_with_machine("UT", ws.to_str().unwrap(), None, None);
        let proj_id = created_ws.projects[0].id.clone();
        let explicit = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "Active turn timeout unit".into(),
                    directive: "work".into(),
                    agent_key: Some(explicit.clone()),
                    project_id: Some(proj_id),
                    workspace_cwd: Some(ws.to_str().unwrap().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create")
            .snapshot;
        let data = BTreeMap::from([("owner".into(), json!(explicit))]);
        rt.store
            .append(&rt.store.journal_path(&task.task_id), "task.started", data)
            .expect("start");
        let snap = rt.store.rebuild_task_snapshot(&task.task_id).expect("snap");
        rt.cache_task_snapshot(&task.task_id, snap);
        (dir, rt, task.task_id)
    }

    #[test]
    fn active_turn_inactivity_keeps_alive_and_enforces_silence_and_4h_ceiling() {
        let now = chrono::Utc::now();
        let started_1807 = now - chrono::Duration::seconds(1_807);
        let progress_10 = (now - chrono::Duration::seconds(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        // 1. Progress 10s ago past old 1800s wall-clock limit -> keep running.
        let (d1, rt1, tid1) = make_running("keep");
        {
            let mut st = rt1.write_scheduler();
            st.active.insert(tid1.clone());
            st.active_started_at.insert(tid1.clone(), started_1807);
        }
        rt1.record_task_real_progress(&tid1, "tool.result", Some(true), &progress_10, None);
        assert!(rt1.enforce_deterministic_deadlines_at(now).is_empty());
        assert_eq!(rt1.get_task(&tid1).unwrap().snapshot.status, TaskStatus::Running);
        ha_store::remove_dir_all_if_exists(&d1).expect("cleanup temp dir");

        // 2. True silence 1807s -> fail inactivity timeout.
        let (d2, rt2, tid2) = make_running("silence");
        {
            let mut st = rt2.write_scheduler();
            st.active.insert(tid2.clone());
            st.active_started_at.insert(tid2.clone(), started_1807);
        }
        assert_eq!(rt2.enforce_deterministic_deadlines_at(now), vec![tid2.clone()]);
        let s2 = rt2.get_task(&tid2).unwrap().snapshot;
        assert_eq!(s2.status, TaskStatus::Failed);
        assert!(s2.error.unwrap().message.contains("静默超时上限 1800"));
        ha_store::remove_dir_all_if_exists(&d2).expect("cleanup temp dir");

        // 3. Ongoing progress at 14405s (4h+) -> fail absolute ceiling.
        let (d3, rt3, tid3) = make_running("abs");
        {
            let mut st = rt3.write_scheduler();
            st.active.insert(tid3.clone());
            st.active_started_at
                .insert(tid3.clone(), now - chrono::Duration::seconds(14_405));
        }
        rt3.record_task_real_progress(&tid3, "tool.result", Some(true), &progress_10, None);
        assert_eq!(rt3.enforce_deterministic_deadlines_at(now), vec![tid3.clone()]);
        let s3 = rt3.get_task(&tid3).unwrap().snapshot;
        assert_eq!(s3.status, TaskStatus::Failed);
        assert!(s3.error.unwrap().message.contains("14400"));
        ha_store::remove_dir_all_if_exists(&d3).expect("cleanup temp dir");
    }
}
