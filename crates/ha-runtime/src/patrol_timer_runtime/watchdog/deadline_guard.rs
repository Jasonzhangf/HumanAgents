use std::sync::Arc;
use super::*;
use ha_operators::fsm::{
    evaluate_deadline_guard, evaluate_unresolved_wait_guard, DeadlineGuardAction,
    DeadlineGuardFacts, DeadlineGuardKind, UnresolvedWaitFacts,
};

impl KernelRuntime {
    /// Non-destructive deadline notifier: never guesses progress, never kills
    /// tasks on silence/wall-clock ceilings, and never re-enqueues stalled work.
    /// Only delivers pending human-approval QQ notices, two-stage human-wait
    /// reminders, and escalates stuck user-root internal approvals to human inbox.
    pub fn enforce_deterministic_deadlines_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.read_scheduler().startup_inference_gate.paused {
            return Vec::new();
        }
        let mut acted = Vec::new();
        self.notify_pending_human_approvals_at(&mut acted);
        self.enforce_human_wait_timeouts_at(now, &mut acted);
        self.enforce_unresolved_wait_timeouts_at(now, &mut acted);
        if !acted.is_empty() {
            self.persist_watchdog_woken_state();
        }
        acted
    }

    /// Recovers interactive root tasks that fell into `Waiting` with zero structural wait
    /// targets (no live reviewer/subtask/delegated peer, no timer, no ticket, no managed
    /// exec, no pending ask/approval/question). Such a state can only be a missed wakeup
    /// and would otherwise appear as an unattributed "等待审查" deadlock. Bounded to at
    /// most two recovery wakes per owner epoch to avoid wake loops.
    pub fn recover_orphaned_waiting_roots_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.read_scheduler().startup_inference_gate.paused {
            return Vec::new();
        }
        let ticket_idx = self.load_ticket_ledger_index();
        let candidates: Vec<(String, String, String, String, u64)> = {
            let st = self.read_scheduler();
            let mailbox = self.read_mailbox();
            let exec_pool = self.read_exec_pool();
            let mut out = Vec::new();
            for snap in st.tasks.values() {
                if snap.archived
                    || snap.stage == Some(TaskStage::Closed)
                    || snap.status != TaskStatus::Waiting
                    || snap.pending_approval.is_some()
                    || snap.pending_ask.is_some()
                    || snap.waiting_question.is_some()
                    || snap.is_design_member()
                    || Self::is_task_inference_paused_in_state(&st, snap)
                {
                    continue;
                }
                if st.active.contains(&snap.task_id)
                    || st.queue.iter().any(|id| id == &snap.task_id)
                    || st.pending_requeue.contains(&snap.task_id)
                    || mailbox
                        .pending_coalesced_wakes
                        .contains_key(&snap.task_id)
                    || mailbox.pending_wave_wake_parents.contains(&snap.task_id)
                {
                    continue;
                }
                let counts = Self::inflight_wait_counts_in_state(
                    &st,
                    &exec_pool,
                    &ticket_idx,
                    &snap.task_id,
                );
                if counts.live_descendants > 0
                    || counts.live_delegated_peers > 0
                    || counts.live_outgoing_tickets > 0
                    || counts.pending_timers > 0
                    || counts.pending_managed_execs > 0
                {
                    continue;
                }
                out.push((
                    snap.task_id.clone(),
                    snap.title.clone(),
                    snap.agent_key.clone().unwrap_or_default(),
                    snap.session_id.clone().unwrap_or_default(),
                    snap.owner_epoch,
                ));
            }
            out
        };
        let mut acted = Vec::new();
        let now_ts = now.timestamp();
        for (tid, title, agent_key, session_id, epoch) in candidates {
            let marker_key = format!("orphan-wait-recovery:{tid}:{epoch}");
            let prev = self
                .read_patrol()
                .patrol_woken_parents
                .get(&marker_key)
                .cloned()
                .unwrap_or_default();
            let mut parts = prev.split(':');
            let last_ts = parts.next().and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
            let attempts = parts.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
            if attempts >= 2 || (last_ts > 0 && now_ts.saturating_sub(last_ts) < 60) {
                continue;
            }
            let next_attempt = attempts.saturating_add(1);
            self.write_patrol().patrol_woken_parents.insert(
                marker_key.clone(),
                format!("{now_ts}:{next_attempt}"),
            );
            let event_id = format!("orphan-wait-recovery:{tid}:{epoch}:{now_ts}");
            let msg = format!(
                "[等待目标恢复] 任务「{title}」（{tid}）当前处于等待态，但已没有任何运行中的审查、子任务、后台编排、跨项目工单、定时器、托管执行或待人工处理项。请立即基于已有上下文继续推进：若确已完成请正常结案；若需要用户决策请调用 ask.user；不要再停在无目标的等待态。"
            );
            match self.wake_task_with_correlated_input(
                &tid,
                &msg,
                "orphan_wait_recovery",
                None,
                "orphan_wait_recovery",
                Some(&event_id),
            ) {
                Ok(_) => {
                    eprintln!(
                        "[ha-runtime][watchdog] orphan waiting root {tid} recovered (attempt {next_attempt}, session {session_id})"
                    );
                    self.append_chat(
                        "assistant",
                        &format!(
                            "[等待目标恢复] 检测到任务「{title}」（{tid}）处于无等待目标的等待态，已自动恢复推进（第 {next_attempt} 次）。"
                        ),
                        (!agent_key.is_empty()).then_some(agent_key.as_str()),
                        Some(&tid),
                        &[],
                    );
                    acted.push(tid);
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][watchdog] orphan waiting root {tid} recovery wake failed: {err}"
                    );
                }
            }
        }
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
                "rigidTimeoutKillEnabled": false,
                "internalApprovalEscalateSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_INTERNAL_APPROVAL_ESCALATE_SECS"),
                "humanWaitFirstTimeoutSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_HUMAN_WAIT_CEO_TIMEOUT_SECS"),
                "humanWaitSecondTimeoutSecs": ha_config::env_tuning_table::env_tuning_u64_or_default("HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS"),
            }
        })
    }

    fn enforce_unresolved_wait_timeouts_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
        acted: &mut Vec<String>,
    ) {
        let limit = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_INTERNAL_APPROVAL_ESCALATE_SECS",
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
                if action == DeadlineGuardAction::EscalateInternalApprovalToHuman {
                    out.push((snap.as_ref().clone(), action, elapsed as i64, wait_counts));
                }
            }
            out
        };
        for (snap, action, elapsed, _wait_counts) in candidates {
            let tid = snap.task_id.clone();
            if action != DeadlineGuardAction::EscalateInternalApprovalToHuman {
                continue;
            }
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
                if snap
                    .pending_approval
                    .as_ref()
                    .is_some_and(|a| !a.requires_human)
                {
                    continue;
                }
                let approval_opt = snap
                    .pending_approval
                    .as_ref()
                    .filter(|a| a.requires_human);
                let waiting_user = snap.pending_ask.is_some()
                    || (snap.waiting_question.is_some() && snap.stage == Some(TaskStage::WaitingUser));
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
    fn active_turn_never_killed_by_silence_or_4h_ceiling() {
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

        // 2. Silence 1807s -> MUST keep running (no rigid inactivity kill).
        let (d2, rt2, tid2) = make_running("silence");
        {
            let mut st = rt2.write_scheduler();
            st.active.insert(tid2.clone());
            st.active_started_at.insert(tid2.clone(), started_1807);
        }
        assert!(rt2.enforce_deterministic_deadlines_at(now).is_empty());
        assert_eq!(rt2.get_task(&tid2).unwrap().snapshot.status, TaskStatus::Running);
        ha_store::remove_dir_all_if_exists(&d2).expect("cleanup temp dir");

        // 3. Running past 14405s (4h+) -> MUST keep running (no rigid wall-clock ceiling kill).
        let (d3, rt3, tid3) = make_running("abs");
        {
            let mut st = rt3.write_scheduler();
            st.active.insert(tid3.clone());
            st.active_started_at
                .insert(tid3.clone(), now - chrono::Duration::seconds(14_405));
        }
        rt3.record_task_real_progress(&tid3, "tool.result", Some(true), &progress_10, None);
        assert!(rt3.enforce_deterministic_deadlines_at(now).is_empty());
        assert_eq!(rt3.get_task(&tid3).unwrap().snapshot.status, TaskStatus::Running);
        ha_store::remove_dir_all_if_exists(&d3).expect("cleanup temp dir");
    }

    #[test]
    fn internal_ask_agent_never_triggers_human_wait_qq_reminder() {
        let now = chrono::Utc::now();
        let (dir, rt, tid) = make_running("internal-ask");
        let stale_ts = (now - chrono::Duration::seconds(900))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let approval = ha_types::PendingApproval {
            approval_id: "apr-internal-ask-1".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "internal ask.agent question".into(),
            requested_by: "proj-x:implicit".into(),
            origin_initiator: "proj-x:explicit".into(),
            current_approver: "proj-x:explicit".into(),
            escalation_chain: vec!["proj-x:implicit".into(), "proj-x:explicit".into(), "human".into()],
            requires_human: false,
            blocked_capability: None,
            created_at: stale_ts,
        };
        let fields = BTreeMap::from([
            ("question".into(), json!("internal ask.agent question")),
            ("reason".into(), json!("internal ask.agent question")),
            ("approval".into(), serde_json::to_value(&approval).unwrap()),
        ]);
        rt.store
            .append(&rt.store.journal_path(&tid), "task.blocked", fields)
            .expect("append task.blocked");
        let snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuilt");
        assert!(!snap.pending_approval.as_ref().unwrap().requires_human);
        rt.cache_task_snapshot(&tid, snap);

        let mut acted = Vec::new();
        rt.enforce_human_wait_timeouts_at(now, &mut acted);
        assert!(
            !acted.contains(&tid),
            "internal requires_human=false approval must never trigger human QQ reminder: acted={acted:?}"
        );
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }
}
