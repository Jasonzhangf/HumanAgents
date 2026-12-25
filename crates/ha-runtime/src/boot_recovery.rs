//! Boot recovery, startup restart-storm gate, and ticket-holder wakeup helpers.

use std::sync::Arc;
use super::*;

pub(crate) const STARTUP_STORM_WINDOW_SECS: i64 = 300; // 5 minutes
pub(crate) const STARTUP_STORM_THRESHOLD: usize = 10; // >= 10 starts within 5 minutes -> single global gate

/// Returns `true` when a persisted `live-turn-context.json` from a prior daemon run is stale
/// and safe to sweep on boot (terminal task, or idle checkpoint-settled task not waiting on
/// human `ask.user` and with no unfinished inbound turn).
pub(crate) fn should_sweep_stale_live_turn_context_on_boot(
    snap: &TaskSnapshot,
    has_unfinished_inbound: bool,
) -> bool {
    if snap.pending_approval.is_some() {
        return false;
    }
    if snap.stage == Some(TaskStage::Closed) || snap.status.is_terminal() {
        return true;
    }
    if has_unfinished_inbound {
        return false;
    }
    if matches!(snap.status, TaskStatus::Running | TaskStatus::Queued) {
        return false;
    }
    !snap.checkpoints.is_empty()
}

/// Deterministic per-task poison-pill evaluation outcome (ADR §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoisonPillDecision {
    Healthy,
    AlreadyQuarantined,
    QuarantineCrashLoop { strikes: usize },
    QuarantineRetryExhausted { retry_count: u64 },
}

pub(crate) fn evaluate_poison_pill_quarantine(
    already_quarantined: bool,
    consecutive_crash_strikes: usize,
    retry_count: u64,
) -> PoisonPillDecision {
    if already_quarantined {
        PoisonPillDecision::AlreadyQuarantined
    } else if consecutive_crash_strikes >= ha_types::POISON_PILL_CRASH_THRESHOLD {
        PoisonPillDecision::QuarantineCrashLoop {
            strikes: consecutive_crash_strikes,
        }
    } else if retry_count >= ha_types::POISON_PILL_RETRY_THRESHOLD {
        PoisonPillDecision::QuarantineRetryExhausted { retry_count }
    } else {
        PoisonPillDecision::Healthy
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingWakeupItem {
    pub project_id: Option<String>,
    pub category: ha_types::InboxCategory,
    pub dedupe_key: String,
    pub inbox_title: String,
    pub summary: String,
}

impl From<&ha_operators::fsm::HolderWakeupItem> for PendingWakeupItem {
    fn from(item: &ha_operators::fsm::HolderWakeupItem) -> Self {
        Self { project_id: item.project_id.clone(), category: item.category, dedupe_key: item.dedupe_key.clone(), inbox_title: item.inbox_title.clone(), summary: item.summary.clone(), }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingWakeHolder {
    pub holder: String,
    pub project_id: Option<String>,
    pub items: Vec<PendingWakeupItem>,
}

impl From<&ha_operators::fsm::BootWakeHolder> for PendingWakeHolder {
    fn from(wh: &ha_operators::fsm::BootWakeHolder) -> Self {
        Self { holder: wh.holder.clone(), project_id: wh.project_id.clone(), items: wh.items.iter().map(PendingWakeupItem::from).collect(), }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartupInferenceGateState {
    pub paused: bool,
    pub recent_restarts: usize,
    pub window_minutes: u64,
    pub pending_task_ids: Vec<String>,
    #[serde(default)]
    pub pending_wake_holders: Vec<PendingWakeHolder>,
    pub reason: Option<String>,
    pub triggered_at: Option<String>,
}

impl KernelRuntime {
    /// Returns `true` iff `tid` has a persisted inbound input (`task.input` / `task.created` /
    /// `task.reopened`) strictly AFTER its latest `turn.end` / `task.closed` / `task.completed` /
    /// `task.failed` / `task.stopped`, meaning the turn was cut off mid-flight before finishing.
    pub(crate) fn has_unfinished_inbound_turn(&self, tid: &str) -> bool {
        let (last_inbound_seq, last_finished_seq) = self.store.replay_fold(
            &self.store.journal_path(tid),
            (0u64, 0u64),
            |(last_in, last_fin), e| match e.kind.as_str() {
                "task.input" | "task.created" | "task.reopened" => {
                    if e.seq > *last_in {
                        *last_in = e.seq;
                    }
                }
                "turn.end" | "task.closed" | "task.completed" | "task.failed" | "task.stopped"
                    if e.seq > *last_fin => {
                        *last_fin = e.seq;
                    }
                _ => {}
            },
        );
        last_inbound_seq > last_finished_seq
    }

    /// Single authoritative ticket-holder wakeup operator shared by boot recovery and runtime
    /// ticket-holder watchdog (zero duplicate wakeup skeletons).
    /// Reopens/inputs the holder's shared main session when idle, or creates a `WakeupRelay` task
    /// if the holder has no shared main session; never interrupts busy or human-waiting sessions.
    pub(crate) fn wake_idle_ticket_holder(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
    ) -> bool {
        self.wake_idle_ticket_holder_for_delivery(holder, project_id, reason, wakeup_msg, None)
    }

    pub(crate) fn wake_idle_ticket_holder_for_delivery(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
        delivery_event_id: Option<&str>,
    ) -> bool {
        let routed_holder =
            ha_operators::fsm::boot_fsm_op::resolve_wakeup_holder_route(holder, project_id);
        let holder = routed_holder.as_ref();
        let clean_event_id = delivery_event_id
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let (already_busy, main_task) = {
            let st = self.read_scheduler();
            let already_busy = st.active.iter().chain(st.queue.iter()).any(|tid| {
                st.tasks.get(tid).is_some_and(|t| {
                    ha_operators::fsm::effective_runtime_slot(t) == holder
                })
            });
            let main_task = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.agent_key.as_deref() == Some(holder)
                        && Self::is_shared_main_session_task(t)
                })
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.clone());
            (already_busy, main_task)
        };
        if clean_event_id.is_none() && already_busy {
            return false;
        }
        if let Some(mtid) = main_task {
            let has_event_id = clean_event_id.is_some();
            let req = crate::task_lifecycle::SessionDeliveryRequest {
                task_id: &mtid,
                title: "派发任务结果通知",
                directive: wakeup_msg,
                formatted_text: (!has_event_id).then_some(wakeup_msg),
                raw_user_text: has_event_id.then_some(wakeup_msg),
                ticket_id: None,
                images: &[],
                banner_tag: "派发结果回传",
                reopen_reason: if has_event_id { "派发结果回传" } else { reason },
                input_source: "ticket_wakeup",
                delivery_event_id: clean_event_id,
                wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::Enqueue {
                    drain_immediately: has_event_id,
                    park_on_approval_wait: has_event_id,
                },
            };
            return match self.deliver_and_wake_task(req) {
                Ok(res) => has_event_id || res.woke,
                Err(error) => {
                    if let Some(event_id) = clean_event_id {
                        eprintln!(
                            "ERROR: failed to persist ticket holder delivery {event_id} for {mtid}: {error}"
                        );
                    } else {
                        eprintln!(
                            "[ha-runtime][boot] failed to deliver/wake {mtid} ({reason}): {error}"
                        );
                    }
                    false
                }
            };
        }
        if already_busy {
            return false;
        }
        if let Some(event_id) = clean_event_id {
            let relay_id = format!(
                "task-wakeup-{}",
                event_id
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            );
            if let Some(existing) = self.get_task(&relay_id).map(|task| task.snapshot) {
                if existing.consumed_delivery_ids.iter().any(|id| id == event_id) {
                    return self.enqueue_without_drain(&relay_id).unwrap_or(false);
                }
                eprintln!("ERROR: wakeup relay identity {relay_id} exists with a different delivery event");
                return false;
            }
            let recovered_cwd = project_id.and_then(|pid| self.find_project_cwd(pid));
            return match self.create_task(
                TaskCreateInput {
                    task_id: Some(relay_id.clone()),
                    delivery_event_id: Some(event_id.to_string()),
                    title: format!("持票唤醒推进：{holder}"),
                    directive: wakeup_msg.to_string(),
                    project_id: project_id.map(str::to_string),
                    agent_key: Some(holder.to_string()),
                    workspace_cwd: recovered_cwd,
                    dispatch_purpose: Some(ha_types::DispatchPurpose {
                        kind: ha_types::DispatchPurposeKind::WakeupRelay,
                        source_task_id: None,
                        target_id: Some(reason.to_string()),
                        scope_ids: Vec::new(),
                        memory_review_trigger: None,
                        reconcile_scope: None,
                    }),
                    task_category: Some(ha_types::TaskCategory::WakeupRelay),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            ) {
                Ok(_) => self.enqueue_without_drain(&relay_id).unwrap_or(false),
                Err(error) => {
                    if self.get_task(&relay_id).is_some_and(|task| {
                        task.snapshot.consumed_delivery_ids.iter().any(|id| id == event_id)
                    }) {
                        return self.enqueue_without_drain(&relay_id).unwrap_or(false);
                    }
                    eprintln!("[ha-runtime] {reason} failed to persist wakeup relay {relay_id}: {error}");
                    false
                }
            };
        }
        let recovered_cwd = project_id.and_then(|pid| self.find_project_cwd(pid));
        let created = self.create_task(
            TaskCreateInput {
                title: format!("持票唤醒推进：{holder}"),
                directive: wakeup_msg.to_string(),
                project_id: project_id.map(str::to_string),
                agent_key: Some(holder.to_string()),
                workspace_cwd: recovered_cwd,
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::WakeupRelay,
                    source_task_id: None,
                    target_id: Some(reason.to_string()),
                    scope_ids: Vec::new(),
                    memory_review_trigger: None,
                    reconcile_scope: None,
                }),
                task_category: Some(ha_types::TaskCategory::WakeupRelay),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        );
        match created {
            Ok(proj) => self
                .enqueue_without_drain(&proj.snapshot.task_id)
                .unwrap_or(false),
            Err(err) => {
                eprintln!("[ha-runtime] {reason} failed to wake holder {holder}: {err}");
                false
            }
        }
    }

    pub(crate) fn load_and_recover(self: &Arc<Self>, skip_recovery: bool) {
        struct LoadedBootTask {
            tid: String,
            snap: TaskSnapshot,
            last_patrol_wakeup: Option<String>,
            last_review_wakeup: Option<(String, String)>,
            has_unfinished_turn: bool,
        }

        let task_ids = self.store.list_task_ids();
        let load_one = |tid: String| -> Option<LoadedBootTask> {
            let (mut snap, last_patrol_wakeup, last_review_wakeup) =
                self.store.rebuild_task_snapshot_with_wakeups(&tid)?;
            Self::slim_cold_task_snapshot(&mut snap);
            let has_unfinished_turn = !skip_recovery
                && !snap.archived
                && snap.stage != Some(TaskStage::Closed)
                && !snap.status.is_terminal()
                && (Self::is_shared_main_session_task(&snap)
                    || snap.status == TaskStatus::Queued
                    || (snap.status == TaskStatus::Waiting && snap.pending_approval.is_none()))
                && self.has_unfinished_inbound_turn(&tid);
            Some(LoadedBootTask {
                tid,
                snap,
                last_patrol_wakeup,
                last_review_wakeup,
                has_unfinished_turn,
            })
        };

        let loaded_tasks: Vec<LoadedBootTask> = if task_ids.len() <= 8 {
            task_ids.into_iter().filter_map(load_one).collect()
        } else {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(8)
                .clamp(4, 16)
                .min(task_ids.len());
            let cursor = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<LoadedBootTask>>> =
                (0..task_ids.len()).map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                if !skip_recovery {
                    scope.spawn(|| {
                        drop(self.load_ticket_ledger_index());
                    });
                    scope.spawn(|| {
                        drop(self.load_bug_ledger());
                    });
                }
                for _ in 0..workers {
                    scope.spawn(|| loop {
                        let idx = cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= task_ids.len() {
                            break;
                        }
                        if let Some(loaded) = load_one(task_ids[idx].clone()) {
                            *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(loaded);
                        }
                    });
                }
            });
            slots
                .into_iter()
                .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
                .collect()
        };

        self.hydrate_task_live_stats_from_usage_ledger();

        let mut pre_stop_snapshots: Vec<TaskSnapshot> = if skip_recovery {
            Vec::new()
        } else {
            Vec::with_capacity(loaded_tasks.len())
        };
        let mut shared_main_with_unfinished_turn: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        type HydratedBatchItem = (
            String,
            TaskSnapshot,
            Option<String>,
            Option<(String, String)>,
            bool,
        );
        let mut hydrated_batch: Vec<HydratedBatchItem> = Vec::with_capacity(loaded_tasks.len());

        for mut item in loaded_tasks {
            if !skip_recovery && self.store.has_task_quarantine(&item.tid).is_some() {
                if self.has_live_turn_context(&item.tid) {
                    self.clear_live_turn_context(&item.tid);
                }
                hydrated_batch.push((
                    item.tid,
                    item.snap,
                    item.last_patrol_wakeup,
                    item.last_review_wakeup,
                    false,
                ));
                continue;
            }
            if !skip_recovery
                && self.has_live_turn_context(&item.tid)
                && should_sweep_stale_live_turn_context_on_boot(
                    &item.snap,
                    item.has_unfinished_turn,
                )
            {
                self.clear_live_turn_context(&item.tid);
            }
            let is_unsettled_review = !skip_recovery
                && !item.snap.archived
                && item.snap.stage != Some(TaskStage::Closed)
                && item.snap.status == TaskStatus::ReadyForReview;
            if item.has_unfinished_turn {
                shared_main_with_unfinished_turn.insert(item.tid.clone());
            }
            let is_session_task = item.snap.session_id.as_deref().is_some_and(|s| !s.trim().is_empty())
                && item.snap.subagent_role.is_none()
                && item.snap.parent_task_id.is_none();
            if !item.snap.archived && is_session_task {
                if let Some(pid) = item.snap.project_id.clone() {
                    if let Some(current_cwd) = self.find_project_cwd(&pid) {
                        if item.snap.workspace_cwd.as_deref() != Some(current_cwd.as_str()) {
                            let mut sm = BTreeMap::new();
                            sm.insert("workspaceCwd".into(), Value::String(current_cwd.clone()));
                            if let Some(old) = item.snap.workspace_cwd.clone() {
                                sm.insert("previousWorkspaceCwd".into(), Value::String(old));
                            }
                            sm.insert(
                                "reason".into(),
                                Value::String("boot_reconcile_project_cwd".into()),
                            );
                            if let Err(err) = self.store.append(
                                &self.store.journal_path(&item.tid),
                                "task.workspace_rebound",
                                sm,
                            ) {
                                eprintln!(
                                    "[ha-runtime][boot] failed to append task.workspace_rebound for {}: {err}",
                                    item.tid
                                );
                            } else {
                                item.snap.workspace_cwd = Some(current_cwd);
                            }
                        }
                    }
                }
            }
            let prev_status_snapshot = item.snap.clone();
            let was_interrupted = !skip_recovery
                && !item.snap.archived
                && item.snap.stage != Some(TaskStage::Closed)
                && item.snap.status == TaskStatus::Running;
            if was_interrupted {
                let mut sm = BTreeMap::new();
                sm.insert(
                    "previousStatus".into(),
                    Value::String(format!("{:?}", item.snap.status)),
                );
                sm.insert("currentStatus".into(), Value::String("Stopped".into()));
                sm.insert(
                    "reason".into(),
                    Value::String("server_restart_interrupted".into()),
                );
                if let Err(err) = self.store.append(
                    &self.store.journal_path(&item.tid),
                    "task.startup_self_check",
                    sm,
                ) {
                    eprintln!(
                        "[ha-runtime][boot] failed to append task.startup_self_check for {}: {err}",
                        item.tid
                    );
                }
                // Memory truth on daemon restart: the old process is gone, so no task is
                // running or holding a live lease until explicitly re-enqueued below.
                Self::normalize_boot_interrupted_task_snapshot(&mut item.snap);
            }
            if !skip_recovery {
                if !prev_status_snapshot.archived
                    && prev_status_snapshot.stage != Some(TaskStage::Closed)
                    && !prev_status_snapshot.status.is_terminal()
                {
                    let consecutive_strikes =
                        self.store.count_consecutive_task_crash_strikes(&item.tid);
                    let decision = evaluate_poison_pill_quarantine(
                        false,
                        consecutive_strikes,
                        prev_status_snapshot.retry_count,
                    );
                    if let Some(reason) = match decision {
                        PoisonPillDecision::QuarantineCrashLoop { strikes } => Some(format!(
                            "poison_pill_crash_loop: {strikes} consecutive crash-interrupted boots (threshold {})",
                            ha_types::POISON_PILL_CRASH_THRESHOLD
                        )),
                        PoisonPillDecision::QuarantineRetryExhausted { retry_count } => {
                            Some(format!(
                                "poison_pill_retry_exhausted: retry_count={retry_count} (threshold {})",
                                ha_types::POISON_PILL_RETRY_THRESHOLD
                            ))
                        }
                        PoisonPillDecision::Healthy | PoisonPillDecision::AlreadyQuarantined => None,
                    } {
                        let record = ha_types::TaskQuarantineRecord {
                            task_id: item.tid.clone(),
                            reason: reason.clone(),
                            crash_strikes: consecutive_strikes,
                            retry_count: prev_status_snapshot.retry_count,
                            previous_status: format!("{:?}", prev_status_snapshot.status),
                            evidence: format!(
                                "taskId={} project={} title={} owner={} strikes={} retryCount={} turnCount={}",
                                item.tid,
                                prev_status_snapshot.project_id.as_deref().unwrap_or("none"),
                                prev_status_snapshot.title,
                                prev_status_snapshot.current_owner.as_deref().unwrap_or("none"),
                                consecutive_strikes,
                                prev_status_snapshot.retry_count,
                                prev_status_snapshot.turn_count,
                            ),
                            quarantined_at: chrono::Utc::now().to_rfc3339(),
                        };
                        if let Err(err) = self.store.append_task_quarantine(&item.tid, &record) {
                            eprintln!(
                                "[ha-runtime][boot_recovery] failed to persist task.quarantined for {}: {err}",
                                item.tid
                            );
                        } else {
                            item.snap.status = TaskStatus::Failed;
                            item.snap.error = Some(ha_types::TaskErrorInfo {
                                code: "poison_pill_quarantined".into(),
                                message: reason.clone(),
                                retryable: false,
                            });
                            shared_main_with_unfinished_turn.remove(&item.tid);
                            self.broadcast_update(
                                "task.state_anomaly",
                                json!({
                                    "taskId": item.tid,
                                    "reason": "poison_pill_quarantined",
                                    "message": reason,
                                    "quarantine": record,
                                }),
                            );
                            eprintln!(
                                "[ha-runtime][boot_recovery] quarantined poison-pill task={} reason={reason}",
                                item.tid
                            );
                            hydrated_batch.push((
                                item.tid,
                                item.snap,
                                item.last_patrol_wakeup,
                                item.last_review_wakeup,
                                false,
                            ));
                            continue;
                        }
                    }
                    if let Some(ckpt) = crate::turn_loop::context::active_resumed_checkpoint(&item.snap) {
                        if let ha_types::CheckpointVersionCompat::Mismatch {
                            checkpoint_policy,
                            current_policy,
                            checkpoint_tool_schema,
                            current_tool_schema,
                            ..
                        } = ha_types::CheckpointVersionCompat::evaluate(ckpt)
                        {
                            eprintln!(
                                "[ha-runtime][boot_recovery] checkpoint version mismatch on task={} ckpt={} policy={}->{} tool_schema={}->{}; will reset tool schema on resume",
                                item.tid,
                                ckpt.checkpoint_id,
                                checkpoint_policy.as_deref().unwrap_or("legacy"),
                                current_policy,
                                checkpoint_tool_schema.as_deref().unwrap_or("legacy"),
                                current_tool_schema,
                            );
                        }
                    }
                }
                pre_stop_snapshots.push(prev_status_snapshot);
            }
            hydrated_batch.push((
                item.tid,
                item.snap,
                item.last_patrol_wakeup,
                item.last_review_wakeup,
                is_unsettled_review,
            ));
        }

        let mut latest_main_by_agent: std::collections::HashMap<String, (TaskStatus, Option<TaskStage>, String)> =
            std::collections::HashMap::new();
        for (_, snap, _, _, _) in &hydrated_batch {
            if !snap.archived && snap.parent_task_id.is_none() && snap.subagent_role.is_none() {
                if let Some(ak) = snap.agent_key.as_deref() {
                    if matches!(
                        ha_types::try_parse_agent_role_from_key(ak),
                        Some(ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit)
                    ) {
                        let replace = latest_main_by_agent
                            .get(ak)
                            .is_none_or(|(_, _, prev_ts)| snap.updated_at >= *prev_ts);
                        if replace {
                            latest_main_by_agent.insert(
                                ak.to_string(),
                                (snap.status, snap.stage, snap.updated_at.clone()),
                            );
                        }
                    }
                }
            }
        }
        let mut cleared_stale_review = false;
        {
            let mut sched = self.write_scheduler();
            let mut patrol = self.write_patrol();
            sched.tasks.reserve(hydrated_batch.len());
            for (tid, snap, last_patrol_wakeup, last_review_wakeup, is_unsettled_review) in
                hydrated_batch
            {
                if let Some(last_sig) = last_patrol_wakeup {
                    patrol.patrol_woken_parents.insert(tid.clone(), last_sig);
                }
                let current_sig = format!("review:{}:{}", tid, snap.owner_epoch);
                let rev_prefix = format!("review:{tid}:");
                let owner_key = snap.current_owner.as_deref().unwrap_or("");
                let owner_settled_or_stopped =
                    latest_main_by_agent.get(owner_key).is_some_and(|(m_status, m_stage, m_ts)| {
                        *m_status == TaskStatus::Stopped
                            || ((*m_stage == Some(TaskStage::Closed) || m_status.is_terminal())
                                && *m_ts >= snap.updated_at)
                    });
                let journal_for_current = last_review_wakeup
                    .as_ref()
                    .filter(|(sig, _)| !is_unsettled_review || sig == &current_sig);
                let persisted_marker = patrol.patrol_woken_parents.get(&current_sig).cloned();
                let hydration_action = ha_operators::fsm::evaluate_boot_review_wakeup_hydration(
                    ha_operators::fsm::BootReviewWakeupHydrationFacts {
                        is_unsettled_review: is_unsettled_review && !owner_settled_or_stopped,
                        has_persisted_marker: persisted_marker.is_some(),
                        has_journal_marker: journal_for_current.is_some(),
                    },
                );
                if is_unsettled_review {
                    let before_len = patrol.patrol_woken_parents.len();
                    patrol
                        .patrol_woken_parents
                        .retain(|k, _| !k.starts_with(&rev_prefix) || k == &current_sig);
                    if patrol.patrol_woken_parents.len() != before_len {
                        cleared_stale_review = true;
                    }
                }
                match hydration_action {
                    ha_operators::fsm::BootReviewWakeupHydrationAction::KeepMaxAttemptMarker => {
                        let p = persisted_marker.as_deref().unwrap_or("");
                        let (_, j) = journal_for_current.expect("checked has_journal_marker");
                        let merged = ha_operators::fsm::merge_review_wakeup_markers(p, j);
                        if persisted_marker.as_deref() != Some(merged.as_str()) {
                            patrol.patrol_woken_parents.insert(current_sig, merged);
                            cleared_stale_review = true;
                        }
                    }
                    ha_operators::fsm::BootReviewWakeupHydrationAction::SeedFromJournalMarker => {
                        let (sig, marker) = journal_for_current.expect("checked has_journal_marker");
                        if patrol
                            .patrol_woken_parents
                            .get(sig)
                            .map(String::as_str)
                            != Some(marker.as_str())
                        {
                            patrol
                                .patrol_woken_parents
                                .insert(sig.clone(), marker.clone());
                            cleared_stale_review = true;
                        }
                    }
                    ha_operators::fsm::BootReviewWakeupHydrationAction::SeedFromPersistedMarker
                    | ha_operators::fsm::BootReviewWakeupHydrationAction::ClearOrNone => {}
                }
                sched.tasks.insert(tid, Arc::new(snap));
            }
        }

        if cleared_stale_review {
            self.persist_watchdog_woken_state();
        }
        if skip_recovery {
            return;
        }

        // Restore pre-restart managed async exec jobs before planning orphan/waiting recovery:
        // any job still `Running` died with the old daemon process group and becomes
        // `InterruptedByRestart` so its task receives a clean wake instead of stray Waiting alerts.
        let pending_managed_exec_tids = self.restore_managed_exec_jobs_on_boot();

        // Collect all tasks currently holding a persisted built-in timer so Boot Recovery does not
        // misclassify timer-waiting or managed-exec-waiting tasks as orphan/dying Waiting tasks.
        let mut pending_timer_task_ids: std::collections::HashSet<String> = self
            .read_exec_pool()
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.clone())
            .collect();
        pending_timer_task_ids.extend(pending_managed_exec_tids);
        match self.pending_timers_table().read_or_default() {
            Ok(items) => {
                for rec in items {
                    if let Some(tid) = rec.task_id {
                        pending_timer_task_ids.insert(tid);
                    }
                }
            }
            Err(err) => {
                eprintln!("[ha-runtime][boot_recovery] read pending-timers failed: {err}");
            }
        }

        // Single-Entry Single-Exit (SESE) Boot Recovery Plan:
        // Compute the deterministic Execution-Authority Conservation plan via pure operator
        // `ha_operators::fsm::resolve_boot_recovery_plan`:
        let (paused_projects, paused_agents): (
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        ) = {
            let st = self.read_scheduler();
            (
                st.inference_pause
                    .paused_projects
                    .keys()
                    .cloned()
                    .collect(),
                st.inference_pause.paused_agents.keys().cloned().collect(),
            )
        };
        let paused_task_ids = self.reconcile_pause_state_against_tasks();
        let persisted_tickets_idx = self.load_ticket_ledger_index();
        use ha_operators::subjects::s7_boot_recovery_plan::{
            s7_boot_recovery_plan, BootRecoveryContext, BootRecoveryPlanRequest,
        };
        use pipeline_runtime::ontology::CompositeChip;
        let boot_ctx = BootRecoveryContext {
            tasks: &pre_stop_snapshots,
            tickets: &persisted_tickets_idx.all,
            shared_main_with_unfinished_turn: &shared_main_with_unfinished_turn,
            pending_timer_task_ids: &pending_timer_task_ids,
            paused_projects: &paused_projects,
            paused_agents: &paused_agents,
            paused_task_ids: &paused_task_ids,
        };
        let plan = *s7_boot_recovery_plan()
            .run(
                &boot_ctx,
                BootRecoveryPlanRequest {
                    recovery_enabled: !skip_recovery,
                },
            )
            .expect("S7_BOOT_RECOVERY_PLAN must plan boot recovery")
            .0
            .expect("boot recovery is enabled when invoked");

        // Prune dead pre-spawned and orphan/parentless child tasks leaf-first on boot.
        if !plan.prune_orphan_children.is_empty() {
            let mut remaining: Vec<String> = plan.prune_orphan_children.clone();
            let max_passes = remaining.len();
            for _ in 0..max_passes {
                let mut next = Vec::new();
                let mut progressed = false;
                for tid in remaining {
                    if self.remove_task_entry(&tid) {
                        progressed = true;
                    } else {
                        next.push(tid);
                    }
                }
                remaining = next;
                if !progressed || remaining.is_empty() {
                    break;
                }
            }
        }

        // Dynamic Runtime Topology Enumeration & Re-Attachment BEFORE queue drain & reconciliation.
        let resuming_ids: std::collections::HashSet<String> = plan
            .resume_tasks
            .iter()
            .map(|r| r.task_id.clone())
            .collect();
        drop(self.rehydrate_runtime_topology(&resuming_ids));

        // Planned OTA Restart vs Crash-Loop Storm Gate:
        let is_planned_restart =
            crate::pause_control::consume_planned_restart_marker(&self.config.data_root, 180);
        let recent_restarts = if is_planned_restart {
            0
        } else {
            self.record_and_count_recent_startups()
        };
        let has_boot_work = !plan.resume_tasks.is_empty() || !plan.wake_holders.is_empty();
        let storm_gate_decision = ha_operators::fsm::boot_fsm_op::evaluate_startup_storm_gate(
            is_planned_restart,
            recent_restarts,
            STARTUP_STORM_THRESHOLD,
            has_boot_work,
        );
        if storm_gate_decision
            == ha_operators::fsm::boot_fsm_op::StartupStormGateDecision::TriggerGatePause
        {
            let pending_ids: Vec<String> = plan
                .resume_tasks
                .iter()
                .map(|r| r.task_id.clone())
                .collect();
            let reason = format!(
                "检测到 {} 分钟内连续非计划重启 {} 次，为防止崩溃循环造成无效推理，已暂停自动推理（待恢复任务 {} 个，待唤醒持票节点 {} 个）。请确认是否继续推理？",
                STARTUP_STORM_WINDOW_SECS / 60,
                recent_restarts,
                pending_ids.len(),
                plan.wake_holders.len()
            );
            let pending_wake_holders: Vec<PendingWakeHolder> = plan
                .wake_holders
                .iter()
                .map(PendingWakeHolder::from)
                .collect();
            {
                let mut st = self.write_scheduler();
                st.startup_inference_gate = StartupInferenceGateState {
                    paused: true,
                    recent_restarts,
                    window_minutes: (STARTUP_STORM_WINDOW_SECS / 60) as u64,
                    pending_task_ids: pending_ids,
                    pending_wake_holders,
                    reason: Some(reason),
                    triggered_at: Some(chrono::Utc::now().to_rfc3339()),
                };
            }
        } else {
            let mut enqueued_any = false;
            // Phase 1: Enqueue all in-place resumed tasks BEFORE draining so DAG `depends_on`
            // edges between recovered tasks never observe a sibling as `Stopped`.
            for r in &plan.resume_tasks {
                let notice = format!(
                    "[启动自检·唤醒当前责任人] 任务「{}」（{}）重启前持久化状态为 {:?}，当前责任人为 {}（尚未交回或关闭）。框架已自动唤醒当前责任人继续处理并交回结果。",
                    r.title, r.task_id, r.prev_status, r.holder
                );
                if let Err(err) = self.send_agent_comm(
                    "framework-self-check",
                    &r.holder,
                    "启动自检：唤醒当前责任人",
                    &notice,
                ) {
                    eprintln!("[ha-runtime][boot_recovery] send_agent_comm to {} failed: {err}", r.holder);
                }
                if let Some(ref creator) = r.creator_id {
                    if creator != &r.holder {
                        if let Err(err) = self.send_agent_comm(
                            "framework-self-check",
                            creator,
                            "启动自检：已唤醒执行责任人",
                            &notice,
                        ) {
                            eprintln!("[ha-runtime][boot_recovery] send_agent_comm to {creator} failed: {err}");
                        }
                    }
                }
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": r.task_id,
                        "currentOwner": r.holder,
                        "previousStatus": format!("{:?}", r.prev_status),
                        "currentStatus": "queued",
                        "reason": "server_restart_wake_current_owner",
                    }),
                );
                if self.enqueue_without_drain(&r.task_id).unwrap_or(false) {
                    enqueued_any = true;
                }
            }

            // Phase 2: ReadyForReview Handoff & Dying-Waiting Inspection Recovery.
            // Strictly at most ONE merged wakeup per holder agent (Zero-Storm Guarantee).
            let wake_holders: Vec<PendingWakeHolder> = plan
                .wake_holders
                .iter()
                .map(PendingWakeHolder::from)
                .collect();
            if self.execute_boot_wake_holders(&wake_holders) {
                enqueued_any = true;
            }

            // Phase 3: Flush restart-interrupted managed exec notices, then single unified queue drain.
            if self.flush_recovered_managed_exec_deliveries(false) {
                enqueued_any = true;
            }
            if enqueued_any {
                self.drain_queue();
            }
        }
        // Single-Owner Boot Reconciliation:
        drop(self.reconcile_global_ticket_and_bug_states());
        let _reclaimed = self.reclaim_stale_claimed_inbox_items();
    }

    fn record_and_count_recent_startups(&self) -> usize {
        let path = self.config.data_root.join("startup-history.json");
        let now = chrono::Utc::now().timestamp();
        let mut timestamps: Vec<i64> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<i64>>(&raw).ok())
            .unwrap_or_default();
        timestamps.retain(|ts| now - *ts <= STARTUP_STORM_WINDOW_SECS);
        timestamps.push(now);
        if let Err(e) = ha_store::write_json_document(&path, &timestamps) {
            eprintln!("[ha-runtime] persist startup-history.json failed: {e}");
        }
        timestamps.len()
    }

    pub fn get_startup_inference_gate(&self) -> StartupInferenceGateState {
        self.read_scheduler()
            .startup_inference_gate
            .clone()
    }

    fn execute_boot_wake_holders(
        self: &Arc<Self>,
        wake_holders: &[PendingWakeHolder],
    ) -> bool {
        let mut enqueued_any = false;
        for wh in wake_holders {
            let mut lines = Vec::with_capacity(wh.items.len() + 2);
            lines.push(format!(
                "[重启恢复·未结案交接与待核查任务] 服务已完成重启，你名下仍有 {} 项未结案交接或卡滞事项等待处理：",
                wh.items.len()
            ));
            for (idx, item) in wh.items.iter().enumerate() {
                let (ref_task_id, ref_ticket_id) =
                    ha_operators::fsm::extract_inbox_ref_ids_from_dedupe_key(Some(&item.dedupe_key));
                if let Some(ref_tid) = ref_task_id {
                    if self.store.has_task_quarantine(ref_tid).is_some() {
                        continue;
                    }
                }
                if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: wh.holder.clone(),
                    project_id: item.project_id.clone().or_else(|| wh.project_id.clone()),
                    category: item.category,
                    priority: ha_types::InboxPriority::P1,
                    title: item.inbox_title.clone(),
                    summary: item.summary.clone(),
                    source: "boot-authority-recovery".into(),
                    dedupe_key: Some(item.dedupe_key.clone()),
                    ref_task_id: ref_task_id.map(str::to_string),
                    ref_ticket_id: ref_ticket_id.map(str::to_string),
                }) {
                    eprintln!(
                        "[ha-runtime][boot] failed to enqueue boot recovery inbox item for {} ({}): {err}",
                        wh.holder, item.dedupe_key
                    );
                }
                lines.push(format!("{}. {} — {}", idx + 1, item.inbox_title, item.summary));
            }
            lines.push("请基于当前持久化状态逐项核查后自主决定：继续执行（task.resume）、正式关闭（task.close）或向用户询问（ask.user）。".to_string());
            let wakeup_msg = lines.join("\n");
            let mut item_keys: Vec<&str> = wh.items.iter().map(|i| i.dedupe_key.as_str()).collect();
            item_keys.sort_unstable();
            item_keys.dedup();
            let boot_delivery_id = format!("boot-recovery:{}:{}", wh.holder, item_keys.join(","));
            if self.wake_idle_ticket_holder_for_delivery(
                &wh.holder,
                wh.project_id.as_deref(),
                "boot_authority_recovery",
                &wakeup_msg,
                Some(&boot_delivery_id),
            ) {
                enqueued_any = true;
            }
        }
        enqueued_any
    }

    /// Resolve the single global startup restart-storm inference gate (works for both headless API & UI modal).
    pub fn resolve_startup_inference_gate(
        self: &Arc<Self>,
        allow_inference: bool,
    ) -> StartupInferenceGateState {
        let (pending_ids, pending_wake_holders) = {
            let mut st = self.write_scheduler();
            if !st.startup_inference_gate.paused {
                return st.startup_inference_gate.clone();
            }
            let ids = std::mem::take(&mut st.startup_inference_gate.pending_task_ids);
            let wake_holders = std::mem::take(&mut st.startup_inference_gate.pending_wake_holders);
            st.startup_inference_gate.paused = false;
            st.startup_inference_gate.reason = None;
            st.startup_inference_gate.triggered_at = None;
            (ids, wake_holders)
        };
        let path = self.config.data_root.join("startup-history.json");
        if let Err(e) = ha_store::write_json_document(&path, &vec![chrono::Utc::now().timestamp()]) {
            eprintln!("[ha-runtime] reset startup-history.json failed: {e}");
        }
        if allow_inference {
            let rt = Arc::clone(self);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let mut enqueued_any = false;
                    for tid in pending_ids {
                        if rt.store.has_task_quarantine(&tid).is_some() {
                            continue;
                        }
                        match rt.enqueue_without_drain(&tid) {
                            Ok(true) => enqueued_any = true,
                            Ok(false) => {}
                            Err(err) => {
                                eprintln!(
                                    "[ha-runtime][boot] failed to enqueue pending task {tid} after startup gate release: {err}"
                                );
                            }
                        }
                    }
                    if rt.execute_boot_wake_holders(&pending_wake_holders) {
                        enqueued_any = true;
                    }
                    if enqueued_any {
                        rt.drain_queue();
                    }
                    rt.check_boot_projects().await;
                });
            } else {
                let mut enqueued_any = false;
                for tid in pending_ids {
                    if self.store.has_task_quarantine(&tid).is_some() {
                        continue;
                    }
                    match self.enqueue_without_drain(&tid) {
                        Ok(true) => enqueued_any = true,
                        Ok(false) => {}
                        Err(err) => {
                            eprintln!(
                                "[ha-runtime][boot] failed to enqueue pending task {tid} after startup gate release: {err}"
                            );
                        }
                    }
                }
                if self.execute_boot_wake_holders(&pending_wake_holders) {
                    enqueued_any = true;
                }
                if enqueued_any {
                    self.drain_queue();
                }
            }
        }
        let updated = self.get_startup_inference_gate();
        self.broadcast_update("runtime.startup_gate_updated", json!(updated));
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cfg(label: &str) -> (std::path::PathBuf, ha_config::KernelRuntimeConfig) {
        let dir = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("boot-quarantine-{label}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create test temp dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (dir, cfg)
    }

    #[test]
    fn evaluate_poison_pill_decision_thresholds_and_streak_reset() {
        assert_eq!(
            evaluate_poison_pill_quarantine(false, 2, 0),
            PoisonPillDecision::Healthy
        );
        assert_eq!(
            evaluate_poison_pill_quarantine(false, 3, 0),
            PoisonPillDecision::QuarantineCrashLoop { strikes: 3 }
        );
        assert_eq!(
            evaluate_poison_pill_quarantine(false, 0, 10),
            PoisonPillDecision::QuarantineRetryExhausted { retry_count: 10 }
        );
        assert_eq!(
            evaluate_poison_pill_quarantine(true, 5, 12),
            PoisonPillDecision::AlreadyQuarantined
        );
    }

    #[tokio::test]
    async fn single_crashing_task_quarantines_while_healthy_sibling_continues() {
        let (dir, cfg) = test_cfg("sibling");
        let rt_seed = KernelRuntime::new(cfg.clone(), true);

        let poison = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Poison task".into(),
                    directive: "Crash on boot".into(),
                    project_id: Some("proj-iso".into()),
                    agent_key: Some("proj-iso:worker-poison".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create poison task");
        let healthy = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Healthy sibling".into(),
                    directive: "Complete normally".into(),
                    project_id: Some("proj-iso".into()),
                    agent_key: Some("proj-iso:worker-healthy".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create healthy sibling");

        let p_journal = rt_seed.store.journal_path(&poison.snapshot.task_id);
        let h_journal = rt_seed.store.journal_path(&healthy.snapshot.task_id);

        rt_seed
            .store
            .append(&p_journal, "task.started", BTreeMap::new())
            .unwrap();
        for _ in 0..2 {
            rt_seed
                .store
                .append(&p_journal, "task.startup_self_check", BTreeMap::new())
                .unwrap();
        }
        rt_seed
            .store
            .append(&h_journal, "task.started", BTreeMap::new())
            .unwrap();

        // Boot 3 triggers quarantine on poison task, while healthy sibling is recovered & queued.
        let rt_boot = KernelRuntime::new(cfg, false);

        let q_rec = rt_boot
            .store
            .has_task_quarantine(&poison.snapshot.task_id)
            .expect("poison task must have active task.quarantined record");
        assert_eq!(q_rec.task_id, poison.snapshot.task_id);
        assert_eq!(q_rec.crash_strikes, ha_types::POISON_PILL_CRASH_THRESHOLD);
        assert!(q_rec.reason.contains("poison_pill_crash_loop"));
        assert!(q_rec.evidence.contains(&poison.snapshot.task_id));

        let poison_after = rt_boot
            .get_task(&poison.snapshot.task_id)
            .expect("poison task remains inspectable");
        assert_eq!(poison_after.snapshot.status, TaskStatus::Failed);
        assert_eq!(
            poison_after.snapshot.error.as_ref().map(|e| e.code.as_str()),
            Some("poison_pill_quarantined")
        );
        assert!(
            !rt_boot
                .store
                .has_task_quarantine(&healthy.snapshot.task_id)
                .is_some(),
            "healthy sibling must NOT be quarantined"
        );
        let healthy_after = rt_boot
            .get_task(&healthy.snapshot.task_id)
            .expect("healthy sibling exists");
        assert_ne!(healthy_after.snapshot.status, TaskStatus::Failed);
        assert!(
            !rt_boot.get_startup_inference_gate().paused,
            "single poison pill must not trip global startup inference gate"
        );

        let p_entries = rt_boot.store.replay(&p_journal);
        let quarantined_count = p_entries
            .iter()
            .filter(|e| e.kind == "task.quarantined")
            .count();
        assert_eq!(quarantined_count, 1);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[tokio::test]
    async fn single_poison_pill_never_trips_global_startup_gate() {
        let (dir, cfg) = test_cfg("no-global-gate");
        let rt_seed = KernelRuntime::new(cfg.clone(), true);
        let poison = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Solo poison".into(),
                    directive: "Repeatedly crash".into(),
                    project_id: Some("proj-solo".into()),
                    agent_key: Some("proj-solo:worker".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create solo poison task");
        let p_journal = rt_seed.store.journal_path(&poison.snapshot.task_id);
        rt_seed
            .store
            .append(&p_journal, "task.started", BTreeMap::new())
            .unwrap();
        for _ in 0..2 {
            rt_seed
                .store
                .append(&p_journal, "task.startup_self_check", BTreeMap::new())
                .unwrap();
        }
        // Seed 12 recent startups inside the 5-minute window to simulate a restart storm.
        let now = chrono::Utc::now().timestamp();
        let history: Vec<i64> = (0..12).map(|i| now - i).collect();
        ha_store::write_json_document(&dir.join("startup-history.json"), &history).unwrap();

        let rt_boot = KernelRuntime::new(cfg, false);
        assert!(rt_boot.store.has_task_quarantine(&poison.snapshot.task_id).is_some());
        assert!(
            !rt_boot.get_startup_inference_gate().paused,
            "quarantining the sole poison pill clears boot work so global gate stays open"
        );
        drop(std::fs::remove_dir_all(&dir));
    }

    #[tokio::test]
    async fn retry_exhaustion_quarantines_task_and_clean_turn_resets_strikes() {
        let (dir, cfg) = test_cfg("retry-and-reset");
        let rt_seed = KernelRuntime::new(cfg.clone(), true);

        let exhausted = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Retry exhausted".into(),
                    directive: "Keep failing".into(),
                    project_id: Some("proj-retry".into()),
                    agent_key: Some("proj-retry:worker".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create exhausted task");
        let e_journal = rt_seed.store.journal_path(&exhausted.snapshot.task_id);
        for _ in 0..ha_types::POISON_PILL_RETRY_THRESHOLD {
            rt_seed
                .store
                .append(&e_journal, "task.retry", BTreeMap::new())
                .unwrap();
        }

        let recovered = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Recovered after turn".into(),
                    directive: "Succeeds between restarts".into(),
                    project_id: Some("proj-retry".into()),
                    agent_key: Some("proj-retry:worker-ok".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create recovered task");
        let r_journal = rt_seed.store.journal_path(&recovered.snapshot.task_id);
        for _ in 0..2 {
            rt_seed
                .store
                .append(&r_journal, "task.startup_self_check", BTreeMap::new())
                .unwrap();
        }
        rt_seed
            .store
            .append(&r_journal, "turn.end", BTreeMap::new())
            .unwrap();
        rt_seed
            .store
            .append(&r_journal, "task.started", BTreeMap::new())
            .unwrap();

        let rt_boot = KernelRuntime::new(cfg, false);
        let q = rt_boot
            .store
            .has_task_quarantine(&exhausted.snapshot.task_id)
            .expect("retry-exhausted task must be quarantined");
        assert!(q.reason.contains("poison_pill_retry_exhausted"));
        assert!(
            rt_boot
                .store
                .has_task_quarantine(&recovered.snapshot.task_id)
                .is_none(),
            "turn.end must reset consecutive crash strikes"
        );
        assert_eq!(
            rt_boot
                .store
                .count_consecutive_task_crash_strikes(&recovered.snapshot.task_id),
            1
        );
        drop(std::fs::remove_dir_all(&dir));
    }

    #[tokio::test]
    async fn boot_sweeps_stale_live_turn_context_but_preserves_ask_user_and_midturn() {
        let (dir, cfg) = test_cfg("boot-sweep");
        let rt_seed = KernelRuntime::new(cfg.clone(), false);

        // (a) Terminal task with stale live-turn-context.json -> swept
        let term = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Terminal stale".into(),
                    directive: "done".into(),
                    project_id: Some("proj-sweep".into()),
                    agent_key: Some("proj-sweep:explicit".into()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let term_id = term.snapshot.task_id;
        ha_operators::task_ops::task_close_op(
            &rt_seed.store,
            &term_id,
            "proj-sweep:explicit",
            &[ha_types::TaskAuthorityRole::Executor, ha_types::TaskAuthorityRole::Creator],
            "succeeded",
            Some("done"),
        )
        .unwrap();
        let term_ltc = rt_seed.live_turn_context_path(&term_id);
        std::fs::create_dir_all(term_ltc.parent().unwrap()).unwrap();
        std::fs::write(&term_ltc, "{}").unwrap();

        // (b) Idle checkpoint-settled non-terminal task with no unfinished inbound turn -> swept
        let idle = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Idle settled".into(),
                    directive: "work".into(),
                    project_id: Some("proj-sweep".into()),
                    agent_key: Some("proj-sweep:explicit".into()),
                    session_id: Some("s-idle".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let idle_id = idle.snapshot.task_id;
        ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
            &rt_seed.store,
            &idle_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "folded".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
            Some(TaskStatus::Waiting),
        )
        .unwrap();
        rt_seed
            .store
            .append(&rt_seed.store.journal_path(&idle_id), "turn.end", BTreeMap::new())
            .unwrap();
        let idle_ltc = rt_seed.live_turn_context_path(&idle_id);
        std::fs::create_dir_all(idle_ltc.parent().unwrap()).unwrap();
        std::fs::write(&idle_ltc, "{}").unwrap();

        // (c) Task waiting on human ask.user -> preserved
        let mut ask_snap = rt_seed.store.rebuild_task_snapshot(&idle_id).unwrap();
        ask_snap.status = TaskStatus::Waiting;
        ask_snap.pending_approval = Some(ha_types::PendingApproval {
            approval_id: "appr-ask".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "need confirmation".into(),
            requested_by: "proj-sweep:explicit".into(),
            origin_initiator: "proj-sweep:explicit".into(),
            current_approver: "user".into(),
            escalation_chain: Vec::new(),
            requires_human: true,
            blocked_capability: None,
            created_at: "2026-12-24T00:00:00Z".into(),
        });
        assert!(!should_sweep_stale_live_turn_context_on_boot(&ask_snap, false));

        // (d) Interrupted mid-turn task (unfinished inbound) -> preserved
        let mid_snap = rt_seed.store.rebuild_task_snapshot(&idle_id).unwrap();
        assert!(!should_sweep_stale_live_turn_context_on_boot(&mid_snap, true));

        let mid = rt_seed
            .create_task(
                TaskCreateInput {
                    title: "Mid-turn".into(),
                    directive: "running work".into(),
                    project_id: Some("proj-sweep".into()),
                    agent_key: Some("proj-sweep:worker".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let mid_id = mid.snapshot.task_id;
        let mid_ltc = rt_seed.live_turn_context_path(&mid_id);
        std::fs::create_dir_all(mid_ltc.parent().unwrap()).unwrap();
        std::fs::write(&mid_ltc, "{}").unwrap();

        let _rt_boot = KernelRuntime::new(cfg, false);
        assert!(!term_ltc.is_file(), "terminal stale live-turn-context.json must be swept");
        assert!(!idle_ltc.is_file(), "idle checkpoint-settled live-turn-context.json must be swept");
        assert!(mid_ltc.is_file(), "interrupted mid-turn live-turn-context.json must be preserved");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

