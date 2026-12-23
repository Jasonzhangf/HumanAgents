use std::sync::Arc;
use super::*;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::fsm::{
    evaluate_deadline_guard, DeadlineGuardAction, DeadlineGuardFacts, DeadlineGuardKind,
};
use ha_operators::runtime_policy_tables::human_timeout_escalation_stage_rule;
use ha_operators::subjects::s7_stall_deadlock_plan::HumanTimeoutEscalationStage;

impl KernelRuntime {
    /// Deterministic deadline guard. It never guesses progress, re-enqueues
    /// stalled tasks, or emits recovery prompts. It only enforces finite
    /// fail-fast deadlines and explicit two-stage human-wait escalation.
    pub fn enforce_deterministic_deadlines_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.read_state().startup_inference_gate.paused {
            return Vec::new();
        }
        let mut acted = Vec::new();
        self.enforce_active_turn_hard_timeouts_at(now, &mut acted);
        self.enforce_ready_for_review_timeouts_at(now, &mut acted);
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
        let st = self.read_state();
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
        let limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_TURN_HARD_TIMEOUT_SECS",
        );
        let candidates: Vec<(String, u64, u64)> = {
            let mut st = self.write_state();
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
                let elapsed = now
                    .signed_duration_since(started)
                    .num_seconds()
                    .max(0) as u64;
                let action = evaluate_deadline_guard(DeadlineGuardFacts {
                    kind: DeadlineGuardKind::ActiveTurn,
                    threshold_reached: elapsed >= limit,
                    escalation_stage: 0,
                });
                if action == DeadlineGuardAction::FailActiveTurnHardTimeout {
                    jobs.push((tid, epoch, elapsed));
                }
            }
            jobs
        };
        for (tid, epoch, elapsed) in candidates {
            let message = format!(
                "任务运行轮次超过硬超时上限 {limit} 秒（实际 {elapsed} 秒），已确定性失败并释放运行槽位；不会后台重试或伪造成功。"
            );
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
                        let mut st = self.write_state();
                        st.tasks.insert(tid.clone(), Arc::new(failed.clone()));
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, &tid);
                        st.active.remove(&tid);
                        st.active_started_at.remove(&tid);
                        st.done_notifies.remove(&tid);
                        st.abort_txs.remove(&tid)
                    };
                    if let Some(tx) = abort_tx {
                        if let Err(_closed) = tx.send(true) {}
                    }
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
                    let _ = self.wake_dependency_dependents(&tid);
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
            let st = self.read_state();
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
                let mut st = self.write_state();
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
                self.write_state()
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
                        let mut st = self.write_state();
                        st.tasks.insert(tid.clone(), Arc::new(closed.clone()));
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, &tid);
                        st.active.remove(&tid);
                        st.active_started_at.remove(&tid);
                        st.abort_txs.remove(&tid);
                        st.patrol_woken_parents.remove(&marker);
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
                    let _ = self.wake_dependency_dependents(&tid);
                    if let Some(pid) = closed.parent_task_id.as_deref() {
                        self.flush_parent_coalesced_wake_if_last_child(pid);
                    }
                    acted.push(tid);
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][deadline] failed to close timed-out ReadyForReview task {tid}: {err}"
                    );
                    self.write_state()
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
        let candidates: Vec<(TaskSnapshot, DeadlineGuardAction, i64)> = {
            let st = self.read_state();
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
                let approval_opt = snap.pending_approval.as_ref();
                let human_approval = approval_opt.is_some_and(|a| a.requires_human);
                let waiting_user =
                    snap.stage == Some(TaskStage::WaitingUser) || snap.pending_ask.is_some();
                if human_approval || waiting_user {
                    continue;
                }
                if !Self::collect_live_descendant_ids_in_state(&st, &snap.task_id).is_empty() {
                    continue;
                }
                let has_running_exec = st.managed_exec_jobs.values().any(|job| {
                    job.task_id == snap.task_id && job.status == ha_types::ManagedExecStatus::Running
                });
                if has_running_exec {
                    continue;
                }
                let anchor_raw = approval_opt
                    .map(|a| a.created_at.as_str())
                    .unwrap_or(snap.updated_at.as_str());
                let Ok(anchor) = chrono::DateTime::parse_from_rfc3339(anchor_raw) else {
                    continue;
                };
                let elapsed = now
                    .signed_duration_since(anchor.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0) as u64;
                let is_user_root_internal_approval = approval_opt.is_some()
                    && snap.parent_task_id.is_none()
                    && snap.creator_id.as_deref() == Some("user");
                let kind = if is_user_root_internal_approval {
                    DeadlineGuardKind::RootInternalApprovalWait
                } else if approval_opt.is_some() {
                    DeadlineGuardKind::InternalApprovalWait
                } else {
                    DeadlineGuardKind::OrphanedWait
                };
                let action = evaluate_deadline_guard(DeadlineGuardFacts {
                    kind,
                    threshold_reached: elapsed >= limit,
                    escalation_stage: 0,
                });
                if matches!(
                    action,
                    DeadlineGuardAction::FailInternalApprovalTimeout
                        | DeadlineGuardAction::EscalateInternalApprovalToHuman
                        | DeadlineGuardAction::FailOrphanedWaitTimeout
                ) {
                    out.push((snap.as_ref().clone(), action, elapsed as i64));
                }
            }
            out
        };
        for (snap, action, elapsed) in candidates {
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
                    self.write_state().tasks.insert(tid.clone(), Arc::new(rebuilt));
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
                        "任务处于等待/阻塞状态超过 {limit} 秒且不存在可等待的审批、提问、子任务或后台命令（实际 {elapsed} 秒），已确定性失败收口。"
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
                        let mut st = self.write_state();
                        st.tasks.insert(tid.clone(), Arc::new(closed.clone()));
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, &tid);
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
                    let _ = self.wake_dependency_dependents(&tid);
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
            let st = self.read_state();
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
                let waiting_user = snap.stage == Some(TaskStage::WaitingUser)
                    || snap.pending_ask.is_some();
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
                let marker_raw = st.patrol_woken_parents.get(&marker).map(String::as_str);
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
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&c.marker) { /* allowed: stage row already read */
                }
                st.patrol_woken_parents
                    .insert(c.marker.clone(), format!("{next_stage}:{}", now.timestamp()));
            }
            let (stage_enum, stage_label, inbox_prefix, wake_source) = match c.action {
                DeadlineGuardAction::EscalateHumanWaitFirst => {
                    let stage = HumanTimeoutEscalationStage::PrincipleCheckOrNotifyUser;
                    let rule = human_timeout_escalation_stage_rule(stage);
                    (stage, rule.stage_label, rule.inbox_prefix, rule.wake_source)
                }
                _ => {
                    let stage = HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision;
                    let rule = human_timeout_escalation_stage_rule(stage);
                    (stage, rule.stage_label, rule.inbox_prefix, rule.wake_source)
                }
            };
            let mut snap = c.snap;
            if !c.has_blocked_capability {
                if let Some(mut ap) = snap.pending_approval.clone() {
                    if ap.current_approver != ha_types::DEFAULT_CEO_AGENT_KEY {
                        ap.current_approver = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
                        let ev_kind = if snap.status == TaskStatus::Waiting {
                            "task.waiting"
                        } else {
                            "task.blocked"
                        };
                        let mut m = BTreeMap::new();
                        m.insert("reason".into(), Value::String(ap.reason.clone()));
                        m.insert("question".into(), Value::String(ap.reason.clone()));
                        m.insert(
                            "proxyAgent".into(),
                            Value::String(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                        );
                        if !c.options.is_empty() {
                            let opt_vals: Vec<Value> = c
                                .options
                                .iter()
                                .map(|s| json!({ "label": s }))
                                .collect();
                            m.insert("options".into(), Value::Array(opt_vals));
                        }
                        if let Ok(v) = serde_json::to_value(&ap) {
                            m.insert("approval".into(), v);
                        }
                        if let Err(err) = self
                            .store
                            .append(&self.store.journal_path(&tid), ev_kind, m)
                        {
                            eprintln!(
                                "[ha-runtime][deadline] failed to persist human-wait CEO escalation for {tid}: {err}"
                            );
                            continue;
                        }
                        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                            snap = rebuilt.clone();
                            self.write_state().tasks.insert(tid.clone(), Arc::new(rebuilt));
                        }
                    }
                }
            }
            let proj_id = snap
                .project_id
                .clone()
                .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
            let explicit_agent = ha_types::default_explicit_agent_for_project(&proj_id);
            let opts_line = if c.options.is_empty() {
                "无预设选项".to_string()
            } else {
                c.options.join(" / ")
            };
            let cap_note = if c.has_blocked_capability {
                "是（涉及高危/受限能力，CEO 不得直接代批，请通过 qqbot.send 联系用户确认）"
            } else {
                "否（非高危/可逆事项）"
            };
            let stage2_body = if c.has_blocked_capability {
                "本项涉及受限高危能力，严禁自行代批；请再次通过 `qqbot.send`（首行 `[CEO]`）提醒用户确认，并保持等待。"
            } else {
                "用户二次超时仍未回复且本项非高危行为：CEO 可基于已核实事实与项目上下文自行抉择，调用 `approval.approve` 或 `approval.reject` 解除阻塞，并必须立即通过 `qqbot.send`（首行 `[CEO]`）与 `user.reply` 向用户汇报所做的选择及理由。"
            };
            let notice = if stage_enum == HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision {
                format!(
                    "[交互二次超时提交 CEO 判别（第 2 阶段：自行抉择并汇报）]\n- 所属项目：{proj_id}\n- 发起显式 Agent：{explicit_agent}\n- 任务：「{}」（`{tid}`）\n- 等待用户总耗时：{} 秒\n- 是否含受限高危能力：{cap_note}\n- 原问题：{}\n- 原选项：{opts_line}\n\n请 CEO 处置：{stage2_body}",
                    snap.title, c.idle_secs, c.question
                )
            } else {
                format!(
                    "[交互超时提交 CEO 判别（第 1 阶段：核对用户习惯原则）]\n- 所属项目：{proj_id}\n- 发起显式 Agent：{explicit_agent}\n- 任务：「{}」（`{tid}`）\n- 等待用户耗时：{} 秒\n- 是否含受限高危能力：{cap_note}\n- 原问题：{}\n- 原选项：{opts_line}\n\n请 CEO 按顺序执行：\n1. 先调用 `user.habits_read` 检查本地 `~/.humanagent/memory/USER.md` 及用户已交代的原则（含该项目专属审批授权规则）；\n2. 若属于用户已交代过的原则且不含受限高危能力：直接按用户交代调用 `approval.approve(taskId=\"{tid}\", note=\"按用户规则...\")` 或 `approval.reject(taskId=\"{tid}\", note=\"按用户规则...\")`，并在 note 中引用对应规则；\n3. 若用户没有交代过（或含受限高危能力）：严禁自行代批，立即通过 `qqbot.send`（首行 `[CEO]`）联系用户审批，说明项目、问题、选项与推荐方案，然后 `turn.end` 等待回复。",
                    snap.title, c.idle_secs, c.question
                )
            };
            let inbox_dedupe_key = if stage_enum
                == HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision
            {
                format!("human-wait-ceo-second:{tid}:{}", c.approval_id)
            } else {
                format!("human-wait-ceo-first:{tid}:{}", c.approval_id)
            };
            if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                target_agent_key: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                category: ha_types::InboxCategory::Approval,
                priority: ha_types::InboxPriority::P0,
                title: format!("{inbox_prefix} [{}]：{}", proj_id, snap.title),
                summary: c.question.chars().take(240).collect(),
                source: explicit_agent,
                dedupe_key: Some(inbox_dedupe_key),
                ref_task_id: Some(tid.clone()),
                ref_ticket_id: snap.ticket_id.clone(),
            }) {
                eprintln!(
                    "[ha-runtime][deadline] failed to enqueue CEO inbox for timed-out human wait {tid}: {err}"
                );
            }
            let delivery_id = format!("human-wait-timeout:{tid}:{}:{stage_label}", snap.owner_epoch);
            let _delivered = self.wake_idle_ticket_holder_for_delivery(
                ha_types::DEFAULT_CEO_AGENT_KEY,
                Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                wake_source,
                &notice,
                Some(&delivery_id),
            );
            self.broadcast_update(
                "task.escalation",
                json!({
                    "taskId": tid,
                    "currentApprover": if c.has_blocked_capability { "human" } else { ha_types::DEFAULT_CEO_AGENT_KEY },
                    "humanWaitTimeoutEscalated": true,
                    "humanWaitTimeoutStage": stage_label,
                    "approvalId": c.approval_id,
                }),
            );
            acted.push(tid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::{task_create_op, TaskCreateInput};
    use ha_store::JsonlStore;

    fn temp_root(label: &str) -> std::path::PathBuf {
        let dir = std::path::PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/deadline-guard-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create isolated tmp root");
        dir
    }

    fn boot(dir: &std::path::Path) -> Arc<KernelRuntime> {
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        KernelRuntime::new(cfg, true)
    }

    #[tokio::test]
    async fn active_turn_hard_timeout_fails_fast_and_releases_slot() {
        let dir = temp_root("active");
        let store = JsonlStore::new(&dir);
        let created = task_create_op(
            &store,
            TaskCreateInput {
                title: "hung active turn".into(),
                directive: "simulate provider hang".into(),
                project_id: Some("proj-a".into()),
                creator_id: Some("proj-a:explicit".into()),
                initial_owner: Some("proj-a:implicit".into()),
                agent_key: Some("proj-a:implicit".into()),
                ..Default::default()
            },
        )
        .expect("create task");
        let rt = boot(&dir);
        let tid = created.task_id.clone();
        let mut snap = rt.get_task(&tid).expect("task snapshot").snapshot;
        snap.status = TaskStatus::Running;
        snap.stage = Some(TaskStage::Executing);
        rt.cache_task_snapshot(&tid, snap);
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        let now = chrono::Utc::now();
        {
            let mut st = rt.write_state();
            st.active.insert(tid.clone());
            st.active_started_at
                .insert(tid.clone(), now - chrono::Duration::hours(2));
            st.abort_txs.insert(tid.clone(), abort_tx);
        }
        let acted = rt.enforce_deterministic_deadlines_at(now);
        assert_eq!(acted, vec![tid.clone()]);
        assert_eq!(
            rt.get_task(&tid).unwrap().snapshot.status,
            TaskStatus::Failed
        );
        assert!(rt.store.replay(&rt.store.journal_path(&tid)).iter().any(|e| e.kind == "task.failed"));
        assert!(!rt.read_state().active.contains(&tid));
        assert!(*abort_rx.borrow());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ready_for_review_deadline_converges_to_closed_failed_not_success() {
        let dir = temp_root("rfr");
        let store = JsonlStore::new(&dir);
        let created = task_create_op(
            &store,
            TaskCreateInput {
                title: "ignored ready for review".into(),
                directive: "wait forever".into(),
                project_id: Some("proj-a".into()),
                creator_id: Some("proj-a:explicit".into()),
                initial_owner: Some("proj-a:explicit".into()),
                agent_key: Some("proj-a:explicit".into()),
                ..Default::default()
            },
        )
        .expect("create task");
        store
            .append(
                &store.journal_path(&created.task_id),
                "task.handoff",
                BTreeMap::from([
                    ("fromOwner".into(), json!("proj-a:implicit")),
                    ("toOwner".into(), json!("proj-a:explicit")),
                    ("ownerEpoch".into(), json!(2)),
                    ("stage".into(), json!("ready_for_review")),
                    ("reason".into(), json!("execution_completed_return_to_creator")),
                ]),
            )
            .expect("handoff");
        let rt = boot(&dir);
        let tid = created.task_id.clone();
        let _ = rt.get_task(&tid).expect("loaded snapshot");
        let future = chrono::Utc::now() + chrono::Duration::hours(2);
        let acted = rt.enforce_deterministic_deadlines_at(future);
        assert!(acted.contains(&tid), "acted={acted:?}");
        let snap = rt.get_task(&tid).unwrap().snapshot;
        assert_eq!(snap.stage, Some(TaskStage::Closed));
        let events = rt.store.replay(&rt.store.journal_path(&tid));
        assert!(events.iter().any(|e| e.kind == "task.closed"));
        let closed = events.iter().rev().find(|e| e.kind == "task.closed").unwrap();
        assert_eq!(
            closed.data.get("outcome").and_then(|v| v.as_str()),
            Some("failed")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
