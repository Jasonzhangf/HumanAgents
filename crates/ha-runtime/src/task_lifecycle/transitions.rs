// @evolution:slow-bedrock
use std::sync::Arc;
use super::*;
use pipeline_runtime::ontology::CompositeChip;

fn live_turn_lru_map() -> &'static std::sync::Mutex<HashMap<String, u64>> {
    static LRU: std::sync::OnceLock<std::sync::Mutex<HashMap<String, u64>>> =
        std::sync::OnceLock::new();
    LRU.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn next_live_turn_lru_tick() -> u64 {
    static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn task_input_fields(
    text: &str,
    source: &str,
    use_directive_field: bool,
    delivery_id: Option<&str>,
) -> Result<(BTreeMap<String, Value>, bool), KernelError> {
    let spec = ha_operators::fsm::classify_task_input_source(
        Some(source), source == "steer", source == "answer",
    )?;
    let text_key = if use_directive_field { "directive" } else { "text" };
    let mut fields = BTreeMap::from([
        (text_key.into(), json!(text)),
        ("source".into(), json!(spec.source)),
        ("isHumanOrigin".into(), json!(spec.is_human_origin)),
    ]);
    if let Some(id) = delivery_id {
        fields.insert("deliveryEventId".into(), json!(id));
    }
    if spec.source == "steer" {
        fields.insert("isSteer".into(), json!(true));
    } else if spec.source == "answer" {
        fields.insert("isAnswer".into(), json!(true));
    }
    Ok((fields, spec.mirror_to_chat))
}
use pipeline_runtime::operators::parse_gate;

/// Inputs for recording one inbound task input journal entry.
pub(crate) struct RecordTaskInput<'a> {
    pub task_id: &'a str,
    pub text: &'a str,
    pub source: &'a str,
    pub raw_user_text: Option<&'a str>,
    pub images: &'a [ImageAttachment],
    pub use_directive_field: bool,
    pub delivery_event_id: Option<&'a str>,
}

impl KernelRuntime {
    /// Lock in scheduler order. An ask, stop, replacement timer or pause cannot
    /// slip between reading the persisted Task and committing its wake.
    pub(crate) fn commit_timer_wake(
        &self,
        id: &str,
        timer_id: &str,
        notice: &str,
    ) -> Result<PatrolTickOutcome, KernelError> {
        use ha_operators::fsm::TimerFireAdmissionAction;
        use PatrolTickOutcome::*;
        let mut drop_persist = false;
        let outcome = {
            let mut st = self.write_scheduler();
            let mut exec_pool = self.write_exec_pool();
            let Some(holder_agent) = exec_pool.pending_timers.get(timer_id).map(|r| r.holder_agent.clone()) else {
                return Ok(Inactive);
            };
            // The write lock opens its journal with create=true. A timer is never a Task creator.
            if !self.store.journal_path(id).try_exists()? {
                if st.tasks.contains_key(id) {
                    return Err(KernelError::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("task journal temporarily unavailable on storage for {id}"),
                    )));
                }
                return Err(KernelError::UnknownTask(id.into()));
            }
            self.store.with_task_journal(id, |journal| {
                let task = journal.rebuild_task_snapshot(id)
                    .ok_or_else(|| KernelError::UnknownTask(id.into()))?;
                let plan_opt = ha_operators::fsm::task_fsm_op::timer_wake_plan(&task)
                    .map_err(KernelError::Invalid)?;
                let target_inactive_or_delivered = plan_opt.is_none()
                    || (task.consumed_delivery_ids.iter().any(|ev| ev == timer_id)
                        && !self.has_unconsumed_midturn_input(id));
                let agent_paused = Self::is_task_inference_paused_in_state(&st, &task)
                    || Self::is_agent_paused_in_state(&st, &holder_agent);
                let task_active = st.active.contains(id);
                if task_active {
                    Self::mark_agent_busy_in_state(&mut st, &holder_agent);
                }
                let action = ha_operators::shared_chips::s4_timer_wake_settlement_chip()
                    .run(
                        &ha_operators::shared_chips::S4_WAKE_POLICY_TABLE,
                        ha_operators::shared_chips::S4TimerWakeRequest {
                            timer_present: true,
                            target_inactive_or_delivered,
                            is_task_bound: true,
                            agent_paused,
                            target_task_active: task_active,
                            agent_busy: false,
                            idle_debounce_satisfied: true,
                        },
                    )
                    .map_err(KernelError::Invalid)?;
                match action {
                    TimerFireAdmissionAction::DropInactive => {
                        drop_persist = exec_pool.pending_timers.remove(timer_id).is_some();
                        Ok(Inactive)
                    }
                    TimerFireAdmissionAction::DeferBusyOrJitter => Ok(DeferredBusy),
                    TimerFireAdmissionAction::FireNow => {
                        let Some(plan) = plan_opt else { return Ok(Inactive) };
                        if !task.consumed_delivery_ids.iter().any(|ev| ev == timer_id) {
                            let (input, _) = task_input_fields(notice, "timer", false, Some(timer_id))?;
                            journal.append(&journal.journal_path(id), "task.input", input)?;
                        }
                        let queued = append_queue_plan(journal, id, plan, timer_id)?;
                        publish_queued(&mut st, id, queued);
                        drop_persist = exec_pool.pending_timers.remove(timer_id).is_some();
                        Ok(Sent)
                    }
                }
            })?
        };
        if drop_persist {
            self.save_pending_timers();
        }
        outcome
    }

    /// Re-evaluates queued successors after a prerequisite Journal fact changes. Queue admission
    /// remains the single readiness gate; duplicate queue entries are coalesced by
    /// `enqueue_without_drain`.
    pub(crate) fn wake_dependency_dependents(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        let dependents: Vec<String> = {
            let st = self.read_scheduler();
            let upstream = st.tasks.get(task_id);
            st.tasks
                .values()
                .filter(|task| {
                    ha_operators::shared_chips::s4_dependency_dependents_selector_chip()
                        .run(
                            &ha_operators::shared_chips::S4_WAKE_POLICY_TABLE,
                            ha_operators::shared_chips::S4DependencySelectorRequest {
                                archived: task.archived,
                                status: task.status,
                                paused: Self::is_task_inference_paused_in_state(&st, task),
                                depends_on_task_id: task
                                    .depends_on
                                    .iter()
                                    .any(|dependency| dependency == task_id),
                                active: st.active.contains(&task.task_id),
                                queued: st.queue.iter().any(|q| q == &task.task_id),
                            },
                        )
                        .unwrap_or(false)
                        && ha_operators::dag_sched_op::evaluate_dependency_wait_edge_in_scope(
                            upstream.map(|v| v.as_ref()),
                            task.dependency_requirements
                                .get(task_id)
                                .copied()
                                .unwrap_or_default(),
                            &st.tasks,
                        )
                        .map(|plan| {
                            plan.readiness != ha_operators::dag_sched_op::DependencyReadiness::Waiting
                        })
                        .unwrap_or(true)
                })
                .map(|task| task.task_id.clone())
                .collect()
        };
        for dependent_id in dependents {
            self.enqueue_without_drain(&dependent_id)?;
        }
        self.drain_queue();
        Ok(())
    }

    /// Single-owner Task status transition helper for boot recovery of interrupted tasks.
    pub(crate) fn normalize_boot_interrupted_task_snapshot(snap: &mut TaskSnapshot) {
        if let Ok(plan) = ha_operators::fsm::evaluate_task_transition(
            snap,
            ha_operators::fsm::TaskOp::Stop,
            &ha_operators::fsm::TaskOpContext::default(),
        ) {
            snap.status = plan.next_status;
        }
    }

    /// Appends `task.queued`, refreshes snapshot in RAM, and pushes `task_id` into `st.queue`
    /// without draining. Used by batch boot/gate recovery so dependent tasks are all queued
    /// before `drain_queue()` evaluates `depends_on`.
    pub(crate) fn enqueue_without_drain(&self, task_id: &str) -> Result<bool, KernelError> {
        let mut st = self.write_scheduler();
        if st.active.contains(task_id) {
            return Ok(false);
        }
        if st.queue.iter().any(|id| id == task_id) {
            return Ok(true);
        }
        commit_queue_transition(self, &mut st, task_id).inspect_err(|err| {
            self.report_admission_error_locked(&mut st, task_id, StartFailure::Requeue, err);
        })
    }

    pub fn enqueue(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        if self.enqueue_without_drain(task_id)? {
            self.drain_queue();
        }
        Ok(())
    }

    /// Single-owner Task wakeup helper executed via `S4_TASK_WAKEUP`.
    /// Updates the task's live human-readable focus phrase (`progressNote`) in-memory, in the
    /// journal, and broadcasts a lightweight `task.updated` delta so the UI reflects it immediately.
    pub(crate) fn set_task_live_focus(&self, task_id: &str, focus: &str) {
        let trimmed = focus.trim();
        if trimmed.is_empty() || !self.read_scheduler().tasks.contains_key(task_id) {
            return;
        }
        let clipped: String = trimmed.chars().take(120).collect();
        let mut upd = BTreeMap::new();
        upd.insert("progressNote".into(), Value::String(clipped.clone()));
        if let Err(err) = self
            .store
            .append(&self.store.journal_path(task_id), "task.updated", upd)
        {
            eprintln!(
                "[ha-runtime][task] failed to append task.updated progressNote for {task_id}: {err}"
            );
        }
        {
            let mut st = self.write_scheduler();
            if let Some(t) = st.tasks.get_mut(task_id) {
                let t = Arc::make_mut(t);
                t.progress_note = Some(clipped.clone());
                t.updated_at = chrono::Utc::now().to_rfc3339();
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "progressNote": clipped }),
        );
    }


    pub(crate) fn mirror_task_input_to_chat(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        text: &str,
        raw_user_text: Option<&str>,
        images: &[ImageAttachment],
    ) {
        let mirror_text = raw_user_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| text.trim());
        if mirror_text.is_empty() && images.is_empty() {
            return;
        }
        let target_agent = snap
            .agent_key
            .as_deref()
            .or(snap.current_owner.as_deref())
            .filter(|s| !s.trim().is_empty());
        if let Some(agent_key) = target_agent {
            let recent = self.read_chat_history(Some(agent_key));
            let already = recent.iter().rev().take(6).any(|m| {
                m.data.get("role").and_then(|v| v.as_str()) == Some("user")
                    && m.data
                        .get("content")
                        .and_then(|v| v.as_str())
                        .map(|c| c.trim() == mirror_text)
                        .unwrap_or(false)
            });
            if !already {
                self.append_chat("user", mirror_text, Some(agent_key), Some(task_id), images);
            }
        }
    }

    pub(crate) fn record_task_input_with_event_id(
        &self,
        input: RecordTaskInput<'_>,
    ) -> Result<Option<ha_types::JournalEntry>, KernelError> {
        let RecordTaskInput {
            task_id,
            text,
            source,
            raw_user_text,
            images,
            use_directive_field,
            delivery_event_id,
        } = input;
        let clean_ev = parse_gate::first_non_empty(&[delivery_event_id.as_deref()]);
        if let Some(ev_id) = clean_ev {
            let already_consumed_in_projection = self
                .read_scheduler()
                .tasks
                .get(task_id)
                .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == ev_id));
            let already_persisted_in_input = self
                .store
                .journal_input_scan(task_id)
                .inbound
                .iter()
                .any(|fact| {
                    fact.kind == ha_store::InboundJournalKind::Input
                        && fact.delivery_event_id.as_deref() == Some(ev_id)
                });
            if already_consumed_in_projection || already_persisted_in_input {
                return Ok(None);
            }
        }
        let (mut inp, mirror_to_chat) = task_input_fields(text, source, use_directive_field, clean_ev)?;
        if let Some(raw) = parse_gate::first_non_empty(&[raw_user_text.as_deref()]) {
            inp.insert("rawUserText".into(), Value::String(raw.to_string()));
        }
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(images) {
                inp.insert("images".into(), v);
            }
        }
        let entry = self
            .store
            .append(&self.store.journal_path(task_id), "task.input", inp)?;
        self.record_task_real_progress(task_id, "task.input", None, &entry.ts, None);
        if mirror_to_chat {
            if let Some(snap) = self.get_task(task_id).map(|t| t.snapshot) {
                self.mirror_task_input_to_chat(task_id, &snap, text, raw_user_text, images);
            }
        }
        if clean_ev.is_some() {
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
            }
        }
        Ok(Some(entry))
    }



    pub(crate) fn has_persisted_task_input_event(&self, task_id: &str, ev_id: &str) -> bool {
        self.store
            .journal_input_scan(task_id)
            .inbound
            .iter()
            .any(|fact| {
                fact.kind == ha_store::InboundJournalKind::Input
                    && fact.delivery_event_id.as_deref() == Some(ev_id)
            })
    }

    /// Single-owner Task wakeup persistence helper called by `task_lifecycle` after
    /// `S4_TASK_WAKEUP` adjudicates the route.
    pub(crate) fn apply_admitted_task_wakeup(
        self: &Arc<Self>,
        admitted: &ha_types::AdmittedTaskWakeup,
        input_text: &str,
    ) -> Result<bool, KernelError> {
        if admitted.route() == ha_types::TaskWakeupRoute::SkipDuplicate {
            return Ok(false);
        }
        let Some(task_ref) = admitted.task() else {
            return Ok(false);
        };
        let task_id = task_ref.task_id();
        let jpath = self.store.journal_path(task_id);
        let spec = ha_operators::fsm::classify_task_input_source(
            Some(admitted.source()),
            admitted.source() == "steer",
            admitted.source() == "answer",
        )?;

        let (is_active, is_queued, coalesce_decision) = if spec.coalesce_notification {
            let st = self.read_scheduler();
            let active = st.active.contains(task_id);
            let queued = st.queue.iter().any(|q| q == task_id);
            let failed_status = st
                .tasks
                .get(task_id)
                .is_some_and(|t| t.status == TaskStatus::Failed);
            let decision = if active || queued || failed_status {
                ha_operators::fsm::NotificationWakeDecision::WakeNow
            } else {
                let window_ms = if self.skip_recovery {
                    0
                } else {
                    self.bedrock_tunables()
                        .turn_loop
                        .notification_coalesce_window_ms
                };
                let elapsed_ms = self
                    .read_mailbox()
                    .last_notification_wake_at
                    .get(task_id)
                    .map(|t| t.elapsed().as_millis().min(u64::MAX as u128) as u64);
                let has_other_live_children = st.tasks.values().any(|child| {
                    !child.archived
                        && child.parent_task_id.as_deref() == Some(task_id)
                        && !matches!(
                            child.stage,
                            Some(TaskStage::Closed | TaskStage::ReadyForReview)
                        )
                        && !child.status.is_terminal()
                });
                ha_operators::fsm::evaluate_notification_wakeup_coalesce(
                    true,
                    window_ms,
                    elapsed_ms,
                    has_other_live_children,
                )
            };
            (active, queued, decision)
        } else {
            (
                false,
                false,
                ha_operators::fsm::NotificationWakeDecision::WakeNow,
            )
        };

        let defer_into_window = spec.coalesce_notification
            && !is_active
            && !is_queued
            && matches!(
                coalesce_decision,
                ha_operators::fsm::NotificationWakeDecision::CoalesceUntil { .. }
            );

        if admitted.route() == ha_types::TaskWakeupRoute::ReopenAndEnqueue && !defer_into_window {
            let mut reopen_data = BTreeMap::new();
            reopen_data.insert(
                "reason".into(),
                Value::String(admitted.reopen_reason().to_string()),
            );
            self.store.append(&jpath, "task.reopened", reopen_data)?;
        }

        let appended = self.record_task_input_with_event_id(RecordTaskInput {
            task_id: task_id,
            text: input_text,
            source: admitted.source(),
            raw_user_text: None,
            images: &[],
            use_directive_field: false,
            delivery_event_id: admitted.delivery_event_id(),
        })?;
        if appended.is_none() {
            return Ok(false);
        }

        if let Some(note) = admitted.progress_note() {
            let mut upd = BTreeMap::new();
            upd.insert("progressNote".into(), Value::String(note.to_string()));
            self.store.append(&jpath, "task.updated", upd)?;
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
        }

        if let ha_operators::fsm::NotificationWakeDecision::CoalesceUntil { delay_ms } =
            coalesce_decision
        {
            if !is_active && !is_queued {
                self.schedule_coalesced_notification_wake(task_id, delay_ms);
                return Ok(true);
            }
        }

        if !spec.coalesce_notification {
            let mut st = self.write_mailbox();
            Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
        }

        if self.defer_requeue_if_active(task_id) {
            Ok(true)
        } else {
            {
                let mut st = self.write_mailbox();
                Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
                st.last_notification_wake_at
                    .insert(task_id.to_string(), Instant::now());
            }
            let enqueued = self.enqueue_without_drain(task_id)?;
            if enqueued {
                self.drain_queue();
            }
            Ok(enqueued)
        }
    }

    pub(crate) fn wake_task_with_correlated_input(
        self: &Arc<Self>,
        task_id: &str,
        input_text: &str,
        reopen_reason: &str,
        progress_note: Option<&str>,
        source: &str,
        delivery_event_id: Option<&str>,
    ) -> Result<bool, KernelError> {
        wake_task_via_chip(
            self,
            task_id,
            input_text,
            reopen_reason,
            progress_note,
            source,
            delivery_event_id,
        )
    }

    pub(crate) fn collect_live_descendants(&self, root_ids: &[String]) -> Vec<String> {
        let st = self.read_scheduler();
        let mut seen: HashSet<String> = root_ids.iter().cloned().collect();
        let mut bfs: VecDeque<String> = root_ids.iter().cloned().collect();
        let mut descendants = Vec::new();
        let is_live_descendant = |t: &TaskSnapshot| {
            let resume_admitted = ha_operators::fsm::evaluate_task_transition(
                t,
                ha_operators::fsm::TaskOp::Resume,
                &ha_operators::fsm::TaskOpContext::default(),
            )
            .is_ok();
            let scheduled = st.active.contains(&t.task_id)
                || st.queue.iter().any(|q| q == &t.task_id);
            let live_status = matches!(
                t.status,
                TaskStatus::Running
                    | TaskStatus::Queued
                    | TaskStatus::Created
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            );
            resume_admitted && (scheduled || live_status)
        };
        for root_id in root_ids {
            let Some(parent) = st.tasks.get(root_id) else {
                continue;
            };
            let is_top_level_user_facing = parent.parent_task_id.is_none()
                && parent.agent_key.as_deref().is_some_and(|k| {
                    matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(k),
                        ha_types::ConsoleAgentRole::Explicit
                            | ha_types::ConsoleAgentRole::Ceo
                            | ha_types::ConsoleAgentRole::TechMaster
                    )
                });
            if !is_top_level_user_facing {
                continue;
            }
            let parent_proj = parent.project_id.as_deref().map(ha_types::canonical_project_id);
            let parent_sid = ha_types::normalize_session_id(parent.session_id.as_deref());
            for t in st.tasks.values() {
                if t.archived
                    || t.stage == Some(TaskStage::Closed)
                    || t.parent_task_id.is_some()
                    || t.task_id == *root_id
                    || !t.task_category.is_standard()
                {
                    continue;
                }
                let same_proj =
                    t.project_id.as_deref().map(ha_types::canonical_project_id) == parent_proj;
                let same_sid =
                    ha_types::normalize_session_id(t.session_id.as_deref()) == parent_sid;
                let not_same_agent = t.agent_key.as_deref() != parent.agent_key.as_deref();
                let owned_by_parent = not_same_agent
                    && (t.creator_id.as_deref() == parent.agent_key.as_deref()
                        || t.manager_id.as_deref() == parent.agent_key.as_deref())
                    && parent.agent_key.is_some();
                if same_proj && same_sid && owned_by_parent && seen.insert(t.task_id.clone()) {
                    if is_live_descendant(t) {
                        descendants.push(t.task_id.clone());
                    }
                    bfs.push_back(t.task_id.clone());
                }
            }
        }
        while let Some(pid) = bfs.pop_front() {
            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) {
                    continue;
                }
                if t.parent_task_id.as_deref() == Some(pid.as_str())
                    && seen.insert(t.task_id.clone())
                {
                    if is_live_descendant(t) {
                        descendants.push(t.task_id.clone());
                    }
                    bfs.push_back(t.task_id.clone());
                }
            }
        }
        descendants
    }

    pub(crate) async fn stop_task_set_internal(
        self: &Arc<Self>,
        task_ids: &[String],
        reason: &str,
        reconcile_plan: bool,
        close_tasks: bool,
    ) -> Result<Vec<String>, KernelError> {
        let mut unique_ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in task_ids {
            if seen.insert(id.clone()) {
                unique_ids.push(id.clone());
            }
        }
        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }
        let id_set: HashSet<String> = unique_ids.iter().cloned().collect();
        let mut exec_txs = Vec::new();
        let mut exec_changed = false;
        let (txs, notifies) = {
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            let mut exec_pool = self.write_exec_pool();
            st.queue.retain(|id| !id_set.contains(id));
            for id in &unique_ids {
                st.pending_requeue.remove(id);
                Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, id);
                let (etxs, echanged) = Self::cancel_managed_exec_for_task_in_state(
                    &mut exec_pool,
                    id,
                    &format!("任务停止，终止关联托管命令：{reason}"),
                );
                exec_txs.extend(etxs);
                exec_changed |= echanged;
            }
            let mut txs = Vec::new();
            let mut notifies = Vec::new();
            for id in &unique_ids {
                if let Some(tx) = st.abort_txs.get(id).cloned() {
                    txs.push(tx);
                }
                if let Some(n) = st.done_notifies.get(id).cloned() {
                    notifies.push(n.notified_owned());
                }
            }
            (txs, notifies)
        };
        for tx in exec_txs {
            if let Err(_closed) = tx.send(true) {}
        }
        if exec_changed {
            self.save_managed_exec_jobs();
        }
        for tx in txs {
            if let Err(_closed) = tx.send(true) {}
        }
        let timeout_ms = ha_operators::fsm::task_fsm_op::resolve_stop_timeout_ms(
            self.config.stop_timeout_ms,
            reason == "steered",
        )
        .map_err(KernelError::Invalid)?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        for done in notifies {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() || tokio::time::timeout(rem, done).await.is_err() {
                return Err(KernelError::Invalid(
                    "停止失败：活动轮次未在期限内完成。".into(),
                ));
            }
        }
        {
            let mut st = self.write_scheduler();
            for id in &unique_ids {
                st.active.remove(id);
                st.abort_txs.remove(id);
                st.done_notifies.remove(id);
                st.pending_requeue.remove(id);
            }
        }
        for id in &unique_ids {
            self.release_cache_slot(id);
        }
        let mut stopped = Vec::new();
        for tid in &unique_ids {
            let snap_before = self
                .read_scheduler()
                .tasks
                .get(tid)
                .cloned();
            let Some(snap_b) = snap_before else {
                continue;
            };
            let stop_summary = format!("任务「{}」已停止：{reason}", snap_b.title);
            let lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
                &snap_b.checkpoints,
                snap_b.active_checkpoint_id.as_deref(),
            );
            let entries = self.store.replay(&self.store.journal_path(tid));
            let (extra_file_changes, extra_changed_paths, extra_lookups) =
                self.collect_subtree_checkpoint_evidence(tid, &snap_b);
            let prev_summary = lineage.active_spine.iter().rev().find_map(|c| {
                let s = c.summary.trim();
                (!s.is_empty() && s != stop_summary.as_str()).then_some(s)
            });
            let result_text = match prev_summary {
                Some(ps) => format!("{stop_summary}\n\n前序有效交接：{ps}"),
                None => stop_summary.clone(),
            };
            let mut prepared = ha_operators::checkpoint_op::prepare_checkpoint(
                CommitCheckpointInput {
                    outcome: "stopped".into(),
                    summary: stop_summary.clone(),
                    turn_count: snap_b.turn_count,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: stop_summary.clone(),
                        purpose: Some(snap_b.title.clone()),
                        process: Some("停止本轮执行并写入收口 checkpoint".into()),
                        result: Some(result_text),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            );
            let stop_trigger = if reason == "steered" {
                ha_operators::checkpoint_op::TurnStopTrigger::Steered
            } else {
                ha_operators::checkpoint_op::TurnStopTrigger::UiStop
            };
            let stop_policy = ha_operators::checkpoint_op::evaluate_turn_stop_compaction_policy(
                stop_trigger,
                close_tasks,
                true,
            );
            ha_operators::checkpoint_op::enrich_checkpoint_with_subtree_evidence(
                &mut prepared,
                &snap_b,
                &entries,
                ha_types::CheckpointKind::TurnTerminal,
                None,
                &extra_file_changes,
                &extra_changed_paths,
                &extra_lookups,
            );
            prepared.set_compaction_status(stop_policy.initial_status);
            prepared.commit(&self.store, tid, None)?;
            if close_tasks {
                ha_operators::task_ops::task_close_op(
                    &self.store, tid, "admin", &[], "stopped", Some(&stop_summary),
                )?;
            }
            let rebuilt = self
                .store
                .rebuild_task_snapshot(tid)
                .ok_or_else(|| KernelError::UnknownTask(tid.clone()))?;
            self.cache_task_snapshot(tid, rebuilt);
            let needs_async_job = stop_policy.execution
                == ha_operators::checkpoint_op::TurnStopCompactionExecution::PersistPendingThenAsync;
            let pre_clear_live = needs_async_job
                .then(|| self.inspect_live_turn_messages(tid))
                .flatten();
            if stop_policy.clear_live_turn_context {
                self.clear_live_turn_context(tid);
            } else if reason == "steered" && !close_tasks {
                let retain_pct = self
                    .bedrock_tunables()
                    .context
                    .live_context_retain_watermark_percent as usize;
                let watermark_tokens = (self.config.context_window_tokens * retain_pct) / 100;
                let latest_tokens = snap_b
                    .agent_key
                    .as_deref()
                    .and_then(|ak| self.latest_task_usage_input_tokens(tid, ak))
                    .unwrap_or(0) as usize;
                if watermark_tokens > 0 && latest_tokens >= watermark_tokens {
                    self.clear_live_turn_context(tid);
                }
            }
            if needs_async_job {
                let lifecycle_trigger = if reason == "steered" {
                    ha_operators::checkpoint_op::CompactionLifecycleTrigger::Steered
                } else {
                    ha_operators::checkpoint_op::CompactionLifecycleTrigger::UiStop
                };
                self.spawn_turn_stop_compaction_job(
                    tid.clone(),
                    reason.to_string(),
                    lifecycle_trigger,
                    pre_clear_live,
                );
            }
            if reconcile_plan {
                self.reconcile_plan_steps_on_terminal(tid, "stopped");
            }
            if reason != "steered" {
                self.emit_explicit_session_summary_if_top_level(tid, &stop_summary);
            }
            self.broadcast_update("task.stopped", json!({ "taskId": tid, "reason": reason }));
            stopped.push(tid.clone());
        }
        if close_tasks {
            for tid in &stopped {
                self.cascade_close_reviewed_children(tid, "stopped");
            }
        }
        Ok(stopped)
    }

    pub async fn stop_task(
        self: &Arc<Self>,
        task_id: &str,
        reason: &str,
    ) -> Result<ProjectedTask, KernelError> {
        {
            let st = self.read_scheduler();
            let snap = st
                .tasks
                .get(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
            ha_operators::fsm::evaluate_task_transition(
                snap,
                ha_operators::fsm::TaskOp::Stop,
                &ha_operators::fsm::TaskOpContext::default(),
            )
            .map_err(KernelError::Invalid)?;
        }
        let mut to_stop = vec![task_id.to_string()];
        if reason != "steered" {
            to_stop.extend(self.collect_live_descendants(&[task_id.to_string()]));
        }
        self.stop_task_set_internal(&to_stop, reason, reason != "steered", reason != "steered")
            .await?;
        if reason != "steered" {
            self.notify_dag_reevaluation(task_id, "task_stopped");
            for stopped_id in &to_stop {
                if let Err(err) = self.wake_dependency_dependents(stopped_id) {
                    eprintln!(
                        "[stop_task] wake_dependency_dependents failed for {stopped_id}: {err}"
                    );
                }
                if let Some(snap) = self.get_task(stopped_id).map(|t| t.snapshot) {
                    if let Some(pid) = snap.parent_task_id.as_deref() {
                        self.flush_parent_coalesced_wake_if_last_child(pid);
                    }
                }
            }
            self.drain_queue();
        }
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    /// Stop all live/queued tasks belonging to a specific agent (CEO, explicit, or implicit)
    /// AND automatically cascade-stop all of their descendant sub-agent tasks.
    pub async fn stop_agent_cascade(self: &Arc<Self>, agent_key: &str, reason: &str) -> Value {
        let stopped_intakes = self.cancel_active_intakes_for_agent(agent_key, reason);
        let root_ids: Vec<String> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key)
                })
                .filter(|t| {
                    ha_operators::fsm::evaluate_task_transition(
                        t,
                        ha_operators::fsm::TaskOp::Stop,
                        &ha_operators::fsm::TaskOpContext::default(),
                    )
                    .is_ok()
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        let mut all_ids = root_ids.clone();
        all_ids.extend(self.collect_live_descendants(&root_ids));
        let stopped = match self.stop_task_set_internal(&all_ids, reason, true, true).await {
            Ok(ids) => ids,
            Err(e) => return json!({"ok": false, "error": e.to_string()}),
        };
        self.broadcast_update(
            "runtime.agent_stopped",
            json!({
                "agentKey": agent_key,
                "stoppedTaskIds": stopped,
                "stoppedIntakeIds": stopped_intakes,
                "reason": reason,
            }),
        );
        json!({
            "ok": true,
            "agentKey": agent_key,
            "stoppedTaskIds": stopped,
            "stoppedIntakeIds": stopped_intakes,
            "count": stopped.len() + stopped_intakes.len(),
        })
    }

    pub async fn stop_session_cascade(
        self: &Arc<Self>,
        agent_key: &str,
        session_id: &str,
        reason: &str,
    ) -> Value {
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        let stopped_intakes = self.cancel_active_intakes_for_session(agent_key, &target_sid, reason);
        let root_ids: Vec<String> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    (t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key))
                        && ha_types::normalize_session_id(t.session_id.as_deref()) == target_sid
                })
                .filter(|t| {
                    ha_operators::fsm::evaluate_task_transition(
                        t,
                        ha_operators::fsm::TaskOp::Stop,
                        &ha_operators::fsm::TaskOpContext::default(),
                    )
                    .is_ok()
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        let mut all_ids = root_ids.clone();
        all_ids.extend(self.collect_live_descendants(&root_ids));
        let stopped = match self.stop_task_set_internal(&all_ids, reason, true, true).await {
            Ok(ids) => ids,
            Err(e) => return json!({"ok": false, "error": e.to_string()}),
        };
        self.broadcast_update(
            "runtime.agent_stopped",
            json!({
                "agentKey": agent_key,
                "sessionId": target_sid,
                "stoppedTaskIds": stopped,
                "stoppedIntakeIds": stopped_intakes,
                "reason": reason,
            }),
        );
        json!({
            "ok": true,
            "agentKey": agent_key,
            "sessionId": target_sid,
            "stoppedTaskIds": stopped,
            "stoppedIntakeIds": stopped_intakes,
            "count": stopped.len() + stopped_intakes.len(),
        })
    }

    /// Global emergency brake: immediately halt ALL reasoning from CEO down through every
    /// project explicit agent, implicit agent, and sub-agent without re-triggering the queue.
    pub async fn stop_all_reasoning(self: &Arc<Self>, reason: &str) -> Value {
        let stopped_intakes = self.cancel_all_active_intakes(reason);
        let all_live_ids: Vec<String> = {
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            st.queue.clear();
            st.pending_requeue.clear();
            for (_, handle) in mailbox.pending_coalesced_wakes.drain() {
                handle.abort();
            }
            let mut ids: HashSet<String> = st.active.iter().cloned().collect();
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(
                        t.status,
                        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                    )
                {
                    ids.insert(t.task_id.clone());
                }
            }
            ids.into_iter().collect()
        };
        let stopped = match self
            .stop_task_set_internal(&all_live_ids, reason, true, false)
            .await
        {
            Ok(ids) => ids,
            Err(e) => return json!({"ok": false, "error": e.to_string()}),
        };
        let plan = ha_operators::fsm::evaluate_pause_scope_reconcile(
            ha_operators::fsm::PauseScope::Global,
            ha_operators::fsm::PauseOp::Pause,
        )
        .expect("PAUSE_SCOPE_RECONCILE_TABLE covers Global/Pause");
        let pause_snapshot = {
            let mut st = self.write_scheduler();
            if let Some(flag) = plan.set_global_paused {
                st.inference_pause.global_paused = flag;
            }
            for id in &stopped {
                if !st.inference_pause.global_frozen_task_ids.contains(id) {
                    st.inference_pause.global_frozen_task_ids.push(id.clone());
                }
            }
            let snap = st.inference_pause.clone();
            crate::pause_control::save_inference_pause_state(&self.config.data_root, &snap);
            snap
        };
        self.broadcast_update(
            "runtime.pause_updated",
            json!({ "scope": "all", "paused": true, "pauseState": pause_snapshot }),
        );
        self.broadcast_update(
            "runtime.emergency_stop",
            json!({
                "stoppedTaskIds": stopped,
                "stoppedIntakeIds": stopped_intakes,
                "reason": reason,
            }),
        );
        json!({
            "ok": true,
            "stoppedTaskIds": stopped,
            "stoppedIntakeIds": stopped_intakes,
            "count": stopped.len() + stopped_intakes.len(),
            "pauseState": pause_snapshot,
        })
    }

    #[doc(hidden)]
    pub fn live_turn_context_path(&self, task_id: &str) -> std::path::PathBuf {
        self.config
            .data_root
            .join("tasks")
            .join(task_id)
            .join("live-turn-context.json")
    }

    /// Updates a running task's `LiveTurnContext` in the bounded hot RAM LRU and optionally
    /// flushes `live-turn-context.json` atomically to disk (preserving `interactive_mode` across
    /// disk reloads while avoiding O(N^2) full JSON rewrites on every read-only tool step).
    pub(crate) fn save_live_turn_context_step(
        &self,
        task_id: &str,
        inbox: &crate::inbox::InboxNotices,
        (holder, role, interactive_mode, workspace_cwd): (
            &str,
            ConsoleAgentRole,
            Option<ha_types::InteractiveMode>,
            Option<&str>,
        ),
        (checkpoint_count, seen_journal_len, seen_goal_patch_seq, folded_goal_patch_seq): (
            usize,
            usize,
            u64,
            u64,
        ),
        messages: &[ha_types::ModelMessage],
        flush_to_disk: bool,
    ) {
        let mut end = messages.len();
        while end > 0
            && messages[end - 1].role == ha_types::MessageRole::Assistant
            && !messages[end - 1].tool_calls.is_empty()
        {
            end -= 1;
        }
        if end == 0 {
            return;
        }
        if flush_to_disk {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct LiveTurnContextRef<'a> {
                inbox: &'a crate::inbox::InboxNotices,
                holder: &'a str,
                role: ConsoleAgentRole,
                #[serde(skip_serializing_if = "Option::is_none")]
                interactive_mode: Option<ha_types::InteractiveMode>,
                workspace_cwd: Option<&'a str>,
                checkpoint_count: usize,
                seen_journal_len: usize,
                seen_goal_patch_seq: u64,
                folded_goal_patch_seq: u64,
                messages: &'a [ha_types::ModelMessage],
            }
            let path = self.live_turn_context_path(task_id);
            if let Some(parent) = path.parent() {
                if let Err(err) = ha_store::ensure_dir_exists(parent) {
                    eprintln!(
                        "[ha-runtime][task] create_dir_all {} failed: {err}",
                        parent.display()
                    );
                }
            }
            let payload = LiveTurnContextRef {
                inbox,
                holder,
                role,
                interactive_mode,
                workspace_cwd,
                checkpoint_count,
                seen_journal_len,
                seen_goal_patch_seq,
                folded_goal_patch_seq,
                messages: &messages[..end],
            };
            if let Ok(raw) = serde_json::to_string(&payload) {
                if let Err(err) = ha_store::write_file_atomic(&path, &raw) {
                    eprintln!(
                        "[ha-runtime][task] failed to persist running live-turn-context snapshot {} for {task_id}: {err}",
                        path.display()
                    );
                }
            }
        }
        let hot_ctx = LiveTurnContext {
            inbox: Some(inbox.clone()),
            holder: holder.to_string(),
            role,
            interactive_mode,
            workspace_cwd: workspace_cwd.map(ToString::to_string),
            checkpoint_count,
            seen_journal_len,
            seen_goal_patch_seq,
            folded_goal_patch_seq,
            messages: messages[..end].to_vec(),
        };
        let cap = self.live_turn_cache_cap.max(1);
        let mut evicted: Option<(String, LiveTurnContext)> = None;
        {
            let mut map = self.live_turn_contexts.lock().unwrap_or_else(|e| e.into_inner());
            let mut lru = live_turn_lru_map().lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= cap && !map.contains_key(task_id) {
                let victim = map
                    .keys()
                    .min_by_key(|k| (lru.get(*k).copied().unwrap_or(0), k.as_str()))
                    .cloned();
                if let Some(evict_key) = victim {
                    if let Some(old_ctx) = map.remove(&evict_key) {
                        evicted = Some((evict_key.clone(), old_ctx));
                    }
                    lru.remove(&evict_key);
                }
            }
            map.insert(task_id.to_string(), hot_ctx);
            lru.insert(task_id.to_string(), next_live_turn_lru_tick());
        }
        if let Some((evict_tid, old_ctx)) = evicted {
            let evict_path = self.live_turn_context_path(&evict_tid);
            if let Ok(raw) = serde_json::to_string(&old_ctx) {
                if let Err(err) = ha_store::write_file_atomic(&evict_path, &raw) {
                    eprintln!("[live-turn] failed to evict context for {evict_tid}: {err:?}");
                }
            }
        }
    }

    /// Persists a task's live turn message history atomically on disk
    /// (`~/.humanagent/tasks/<task_id>/live-turn-context.json`) and keeps a hardware-adaptive
    /// bounded hot cache in memory (4 entries on compact devices, up to 48 on desktop).
    #[doc(hidden)]
    pub fn save_live_turn_context(&self, task_id: &str, mut ctx: LiveTurnContext) {
        while ctx
            .messages
            .last()
            .map(|m| m.role == ha_types::MessageRole::Assistant && !m.tool_calls.is_empty())
            .unwrap_or(false)
        {
            ctx.messages.pop();
        }
        if ctx.messages.is_empty() {
            return;
        }
        let path = self.live_turn_context_path(task_id);
        if let Ok(raw) = serde_json::to_string(&ctx) {
            if let Err(err) = ha_store::write_file_atomic(&path, &raw) {
                eprintln!(
                    "[ha-runtime][task] failed to persist live-turn-context snapshot {} for {task_id}: {err}",
                    path.display()
                );
            }
        }
        let cap = self.live_turn_cache_cap.max(1);
        let mut map = self.live_turn_contexts.lock().unwrap_or_else(|e| e.into_inner());
        let mut lru = live_turn_lru_map().lock().unwrap_or_else(|e| e.into_inner());
        while map.len() >= cap && !map.contains_key(task_id) {
            let victim = map
                .keys()
                .min_by_key(|k| (lru.get(*k).copied().unwrap_or(0), k.as_str()))
                .cloned();
            if let Some(evict_key) = victim {
                map.remove(&evict_key);
                lru.remove(&evict_key);
            } else {
                break;
            }
        }
        map.insert(task_id.to_string(), ctx);
        lru.insert(task_id.to_string(), next_live_turn_lru_tick());
    }

    /// Loads a saved live turn context from memory first, falling back to disk after a daemon restart.
    pub(crate) fn take_live_turn_context(&self, task_id: &str) -> Option<LiveTurnContext> {
        let removed = self
            .live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        live_turn_lru_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        if let Some(ctx) = removed {
            return Some(ctx);
        }
        let path = self.live_turn_context_path(task_id);
        ha_store::read_json_document::<LiveTurnContext>(&path)
            .ok()
            .flatten()
    }

    /// Read-only snapshot of the active live-turn message history for context inspection.
    /// Does not consume or mutate the warm cache / disk snapshot.
    pub fn inspect_live_turn_messages(&self, task_id: &str) -> Option<Vec<ha_types::ModelMessage>> {
        if let Some(ctx) = self
            .live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
        {
            live_turn_lru_map()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(task_id.to_string(), next_live_turn_lru_tick());
            return Some(ctx.messages.clone());
        }
        let path = self.live_turn_context_path(task_id);
        ha_store::read_json_document::<LiveTurnContext>(&path)
            .ok()
            .flatten()
            .map(|ctx| ctx.messages)
    }

    /// Returns `true` if `task_id` currently has a warm `LiveTurnContext` in memory or on disk.
    pub fn has_live_turn_context(&self, task_id: &str) -> bool {
        if self
            .live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(task_id)
        {
            return true;
        }
        self.live_turn_context_path(task_id).is_file()
    }

    /// Returns `true` if `task_id` currently holds an active execution slot.
    pub fn is_task_active(&self, task_id: &str) -> bool {
        self.read_scheduler().active.contains(task_id)
    }

    /// Clears persisted live turn context and stale per-task input-token usage
    /// whenever a turn ends terminally or folds into a newly committed Checkpoint.
    pub(crate) fn clear_live_turn_context(&self, task_id: &str) {
        self.live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        live_turn_lru_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        self.clear_latest_task_usage_input_tokens(task_id);
        let ltc_path = self.live_turn_context_path(task_id);
        if let Err(err) =
            ha_types::with_path_lock(&ltc_path, || ha_store::remove_file_if_exists(&ltc_path))
        {
            eprintln!(
                "[ha-runtime][task] remove {} failed: {err}",
                ltc_path.display()
            );
        }
    }

    /// Global resume: restarts all tasks frozen in `inference-pause.json` (and any remaining
    /// non-archived, non-closed `Stopped` tasks) through `PAUSE_SCOPE_RECONCILE_TABLE` and
    /// `PAUSE_ENTRY_DISPOSITION_TABLE`.
    pub async fn resume_all_reasoning(self: &Arc<Self>) -> Value {
        let plan = ha_operators::fsm::evaluate_pause_scope_reconcile(
            ha_operators::fsm::PauseScope::Global,
            ha_operators::fsm::PauseOp::Resume,
        )
        .expect("PAUSE_SCOPE_RECONCILE_TABLE covers Global/Resume");
        let mut target_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let cleared_pause_state = {
            let mut st = self.write_scheduler();
            let had_pause_entries = st.inference_pause.global_paused
                || !st.inference_pause.global_frozen_task_ids.is_empty()
                || !st.inference_pause.paused_projects.is_empty()
                || !st.inference_pause.paused_agents.is_empty();
            let mut frozen_from_pause = Vec::new();
            if plan.clear_global_frozen_all {
                frozen_from_pause
                    .extend(std::mem::take(&mut st.inference_pause.global_frozen_task_ids));
            }
            if plan.clear_all_projects {
                for (_, tids) in std::mem::take(&mut st.inference_pause.paused_projects) {
                    frozen_from_pause.extend(tids);
                }
            }
            if plan.clear_all_agents {
                for (_, tids) in std::mem::take(&mut st.inference_pause.paused_agents) {
                    frozen_from_pause.extend(tids);
                }
            }
            if let Some(flag) = plan.set_global_paused {
                st.inference_pause.global_paused = flag;
            }
            let updated_pause = if had_pause_entries {
                let snap = st.inference_pause.clone();
                crate::pause_control::save_inference_pause_state(&self.config.data_root, &snap);
                Some(snap)
            } else {
                None
            };
            for tid in frozen_from_pause {
                if seen.insert(tid.clone()) {
                    target_ids.push(tid);
                }
            }
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && (t.status == TaskStatus::Stopped
                        || (had_pause_entries
                            && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                            && !st.active.contains(&t.task_id)
                            && !st.queue.iter().any(|q| q == &t.task_id)))
                    && seen.insert(t.task_id.clone())
                {
                    target_ids.push(t.task_id.clone());
                }
            }
            updated_pause
        };
        if let Some(updated) = cleared_pause_state {
            self.broadcast_update(
                "runtime.pause_updated",
                json!({ "scope": "all", "paused": false, "pauseState": updated }),
            );
        }
        let resumed = self.resume_candidate_tasks_via_pause_table(target_ids);
        self.broadcast_update("runtime.resumed_all", json!({ "resumedTaskIds": resumed }));
        json!({
            "ok": true,
            "resumedTaskIds": resumed,
            "count": resumed.len(),
        })
    }

    /// Delivers a regular follow-up user message to an active task as a tail `task.input`
    /// WITHOUT auto-writing `task.goal_amended` (preserves frozen KV-cache prefixes and
    /// lets the executing Agent judge whether the follow-up is Q&A, detail `append`, or
    /// goal `replace`).
    pub async fn deliver_followup_input_with_delivery_id(
        self: &Arc<Self>,
        task_id: &str,
        text: &str,
        images: Vec<ImageAttachment>,
        delivery_event_id: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("追问内容不能为空".to_string()));
        }
        let clean_delivery_id = delivery_event_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned);

        let is_active_now = {
            let _amend_guard = self.goal_amend_lock.lock().unwrap_or_else(|e| e.into_inner());
            let (already_recorded, needs_stage_exec) = {
                let st = self.read_scheduler();
                let snap = st
                    .tasks
                    .get(task_id)
                    .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
                if snap.archived || snap.stage == Some(TaskStage::Closed) {
                    return Err(KernelError::Invalid(format!(
                        "任务 {task_id} 已关闭或归档，无法投递追问"
                    )));
                }
                let dedup = clean_delivery_id.as_deref().is_some_and(|did| {
                    snap.consumed_delivery_ids.iter().any(|x| x == did)
                });
                let active = st.active.contains(task_id);
                let needs_exec = !active && snap.stage != Some(TaskStage::Executing);
                (dedup, needs_exec)
            };
            if already_recorded {
                return self
                    .get_task(task_id)
                    .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()));
            }
            self.record_task_input_with_event_id(RecordTaskInput {
                task_id: task_id,
                text: trimmed,
                source: "user",
                raw_user_text: Some(trimmed),
                images: &images,
                use_directive_field: false,
                delivery_event_id: clean_delivery_id.as_deref(),
            })?;
            if needs_stage_exec {
                let jpath = self.store.journal_path(task_id);
                self.store.append(
                    &jpath,
                    "task.updated",
                    BTreeMap::from([("stage".into(), Value::String("executing".into()))]),
                )?;
            }
            if let Some(current) = self.store.rebuild_task_snapshot(task_id) {
                self.cache_task_snapshot(task_id, current);
            }
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            if st.active.contains(task_id) {
                st.pending_requeue.insert(task_id.to_string());
                Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
                true
            } else {
                false
            }
        };

        if !is_active_now {
            if self.enqueue_without_drain(task_id)? {
                self.drain_queue();
            } else if !self.read_scheduler().active.contains(task_id) {
                return Err(KernelError::Invalid(format!("任务 {task_id} 尚未确认恢复入队")));
            }
        }
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    /// Appends a non-destructive goal supplement/amendment patch to an existing task without
    /// replacing its immutable `directive` or killing a running turn (warm KV-cache safe).
    pub async fn amend_task_goal_with_delivery_id(
        self: &Arc<Self>,
        task_id: &str,
        patch_text: &str,
        images: Vec<ImageAttachment>,
        delivery_event_id: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        self.amend_task_goal_with_mode(
            task_id,
            (ha_types::GoalPatchMode::Append, patch_text, None),
            images,
            (delivery_event_id, true),
        )
        .await
    }

    /// Records a typed (`append` or `replace`) goal update patch on an existing task without
    /// mutating its frozen `directive`. When called by an Agent's `task.update_goal` tool,
    /// pass `emit_task_input = false` so no synthetic user message is injected.
    pub async fn amend_task_goal_with_mode(
        self: &Arc<Self>,
        task_id: &str,
        (mode, patch_text, optional_title): (ha_types::GoalPatchMode, &str, Option<&str>),
        images: Vec<ImageAttachment>,
        (delivery_event_id, emit_task_input): (Option<&str>, bool),
    ) -> Result<ProjectedTask, KernelError> {
        self.amend_task_goal_portfolio(
            task_id,
            (mode, patch_text, optional_title),
            ha_types::GoalPortfolioPatchMeta::default(),
            images,
            (delivery_event_id, emit_task_input),
        )
        .await
    }

    pub async fn amend_task_goal_portfolio(
        self: &Arc<Self>,
        task_id: &str,
        (mode, patch_text, optional_title): (ha_types::GoalPatchMode, &str, Option<&str>),
        portfolio_meta: ha_types::GoalPortfolioPatchMeta,
        images: Vec<ImageAttachment>,
        (delivery_event_id, emit_task_input): (Option<&str>, bool),
    ) -> Result<ProjectedTask, KernelError> {
        let trimmed = patch_text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("目标内容不能为空".to_string()));
        }
        let clean_delivery_id = delivery_event_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned);
        let clean_title = optional_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| ha_operators::intake_op::sanitize_requirement_title(s).ok());

        let result = {
            let _amend_guard = self.goal_amend_lock.lock().unwrap_or_else(|e| e.into_inner());
            let (already_recorded, next_seq, needs_stage_exec) = {
                let st = self.read_scheduler();
                let snap = st
                    .tasks
                    .get(task_id)
                    .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
                if snap.archived || snap.stage == Some(TaskStage::Closed) {
                    return Err(KernelError::Invalid(format!(
                        "任务 {task_id} 已关闭或归档，无法更新目标"
                    )));
                }
                let dedup = clean_delivery_id.as_deref().is_some_and(|did| {
                    snap.goal_patches
                        .iter()
                        .any(|p| p.delivery_event_id.as_deref() == Some(did))
                });
                let active = st.active.contains(task_id);
                let needs_exec = emit_task_input && !active && snap.stage != Some(TaskStage::Executing);
                (dedup, snap.active_goal_patch_seq.saturating_add(1), needs_exec)
            };
            if already_recorded {
                None
            } else {
                let clean_goal_id = portfolio_meta
                    .goal_id
                    .as_deref()
                    .map(ha_types::normalize_goal_short_tag)
                    .filter(|s| !s.is_empty());
                let clean_goal_status = portfolio_meta
                    .goal_status
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let clean_linked_ids: Vec<Value> = portfolio_meta
                    .linked_task_ids
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| Value::String(s.to_string()))
                    .collect();
                let mut amend_data = BTreeMap::new();
                amend_data.insert("patchSeq".into(), Value::from(next_seq));
                amend_data.insert("mode".into(), Value::String(mode.as_str().to_string()));
                amend_data.insert("patchText".into(), Value::String(trimmed.to_string()));
                if let Some(ref gid) = clean_goal_id {
                    amend_data.insert("goalId".into(), Value::String(gid.clone()));
                }
                if let Some(ref gst) = clean_goal_status {
                    amend_data.insert("goalStatus".into(), Value::String(gst.clone()));
                }
                if !clean_linked_ids.is_empty() {
                    amend_data.insert("linkedTaskIds".into(), Value::Array(clean_linked_ids));
                }
                if emit_task_input {
                    amend_data.insert("rawUserText".into(), Value::String(trimmed.to_string()));
                }
                if let Some(ref did) = clean_delivery_id {
                    amend_data.insert("deliveryEventId".into(), Value::String(did.clone()));
                }
                if needs_stage_exec {
                    amend_data.insert("stage".into(), Value::String("executing".into()));
                }
                let jpath = self.store.journal_path(task_id);
                self.store.append(&jpath, "task.goal_amended", amend_data)?;

                if let Some(ref title) = clean_title {
                    self.store.append(
                        &jpath,
                        "task.updated",
                        BTreeMap::from([("title".into(), Value::String(title.clone()))]),
                    )?;
                }

                if emit_task_input {
                    self.record_task_input_with_event_id(RecordTaskInput {
                        task_id: task_id,
                        text: trimmed,
                        source: "amend",
                        raw_user_text: Some(trimmed),
                        images: &images,
                        use_directive_field: false,
                        delivery_event_id: clean_delivery_id.as_deref(),
                    })?;
                }

                if let Some(current) = self.store.rebuild_task_snapshot(task_id) {
                    self.cache_task_snapshot(task_id, current);
                }
                let mut st = self.write_scheduler();
                let mut mailbox = self.write_mailbox();
                let is_active_now = st.active.contains(task_id);
                if emit_task_input && is_active_now {
                    st.pending_requeue.insert(task_id.to_string());
                    Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
                }
                Some((next_seq, is_active_now))
            }
        };

        let Some((next_seq, is_active_now)) = result else {
            return self
                .get_task(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()));
        };

        if let Some(ref title) = clean_title {
            if let Some(task) = self.get_task(task_id) {
                if Self::can_auto_rename_project_from_task(&task.snapshot) {
                    if let Some(proj_id) = task
                        .snapshot
                        .project_id
                        .filter(|pid| !pid.trim().is_empty() && !ha_types::is_global_project(pid))
                    {
                        let _ignored = self.auto_rename_project_if_unlocked(&proj_id, title);
                    }
                }
            }
        }

        self.broadcast_update(
            "task.goal_amended",
            serde_json::json!({
                "taskId": task_id,
                "goalPatchSeq": next_seq,
                "mode": mode.as_str(),
            }),
        );
        if emit_task_input && !is_active_now {
            if self.enqueue_without_drain(task_id)? {
                self.drain_queue();
            } else if !self
                .read_scheduler()
                .active
                .contains(task_id)
            {
                return Err(KernelError::Invalid(format!("任务 {task_id} 尚未确认恢复入队")));
            }
        }
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    /// Steers a running or stopped task to a corrected goal and immediately resumes execution.
    pub async fn steer_task(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<ProjectedTask, KernelError> {
        self.steer_task_with_delivery_id(task_id, corrected_directive, images, None)
            .await
    }

    pub async fn steer_task_with_delivery_id(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        images: Vec<ImageAttachment>,
        delivery_event_id: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        self.steer_task_with_delivery_id_from_source(
            task_id,
            corrected_directive,
            images,
            delivery_event_id,
            "steer",
        )
        .await
    }

    pub(crate) async fn steer_task_with_delivery_id_from_source(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        images: Vec<ImageAttachment>,
        delivery_event_id: Option<&str>,
        input_source: &str,
    ) -> Result<ProjectedTask, KernelError> {
        let human = ha_operators::fsm::classify_task_input_source(Some(input_source), false, false)?
            .is_human_origin;
        let needs_stop = {
            let st = self.read_scheduler();
            let snap = st
                .tasks
                .get(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
            ha_operators::fsm::evaluate_task_transition(
                snap,
                ha_operators::fsm::TaskOp::Steer,
                &ha_operators::fsm::TaskOpContext::default(),
            )
            .map_err(KernelError::Invalid)?;
            snap.status != TaskStatus::Stopped
        };
        if needs_stop {
            self.stop_task_set_internal(&[task_id.to_string()], "steered", false, false)
                .await?;
        }
        let mut upd = BTreeMap::new();
        upd.insert(
            "progressNote".into(),
            Value::String(format!(
                "Steer 纠偏：{}",
                parse_gate::truncate_chars(corrected_directive, 120, "").0
            )),
        );
        upd.insert("stage".into(), Value::String("executing".into()));
        if let Some(id) = delivery_event_id {
            upd.insert("steerDeliveryEventId".into(), Value::String(id.to_owned()));
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", upd)?;

        self.record_task_input_with_event_id(RecordTaskInput {
            task_id: task_id,
            text: corrected_directive,
            source: input_source,
            raw_user_text: human.then_some(corrected_directive),
            images: &images,
            use_directive_field: false,
            delivery_event_id: delivery_event_id,
        })?;

        self.finish_steer(task_id, corrected_directive, false)
    }

    pub(crate) fn finish_steer(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        handed_off: bool,
    ) -> Result<ProjectedTask, KernelError> {
        if !handed_off {
            let rebuilt = self.store.rebuild_task_snapshot(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_owned()))?;
            let epoch = rebuilt.owner_epoch;
            let owner = rebuilt
                .agent_key
                .ok_or_else(|| KernelError::Invalid(format!("missing steer executor: {task_id}")))?;
            task_handoff_op(
                &self.store,
                task_id,
                "explicit",
                &owner,
                epoch,
                TaskStage::Executing,
                Some("steered"),
                Some(corrected_directive),
            )?;
            let current = self.store.rebuild_task_snapshot(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_owned()))?;
            self.cache_task_snapshot(task_id, current);
        }
        self.ensure_delivery_queued(task_id)?;
        self.get_task(task_id).ok_or_else(|| KernelError::UnknownTask(task_id.to_owned()))
    }

    pub(crate) fn ensure_delivery_queued(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        if !self.enqueue_without_drain(task_id)? {
            return Err(KernelError::Invalid(format!("任务 {task_id} 尚未确认恢复入队")));
        }
        self.drain_queue();
        Ok(())
    }

    pub(crate) fn release_cache_slot(&self, task_id: &str) -> Option<String> {
        self.cache_slot_pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .release_task(task_id)
    }

    pub(crate) fn release_cache_slot_if_terminal(&self, task_id: &str, snapshot: &TaskSnapshot) {
        if ha_operators::cache_slot_op::should_release_slot_on_state(
            snapshot.stage,
            snapshot.status,
        ) {
            self.release_cache_slot(task_id);
        }
    }

    pub fn cache_task_snapshot(&self, task_id: &str, snapshot: TaskSnapshot) {
        self.release_cache_slot_if_terminal(task_id, &snapshot);
        self.write_scheduler()
            .tasks
            .insert(task_id.to_string(), Arc::new(snapshot));
    }

    /// Single authoritative task state commit funnel (`BUG-0017` / `BUG-0020`):
    /// rebuilds the `TaskSnapshot` from the append-only `ha-store` Journal, atomically updates
    /// `TaskSchedulerState.tasks`, and broadcasts the SSE update event through one exit.
    pub fn commit_task_state_and_broadcast(
        &self,
        task_id: &str,
        event_kind: &str,
        event_payload: Value,
    ) -> Option<TaskSnapshot> {
        let rebuilt = self.store.rebuild_task_snapshot(task_id)?;
        self.cache_task_snapshot(task_id, rebuilt.clone());
        self.broadcast_update(event_kind, event_payload);
        Some(rebuilt)
    }

    /// Standard guarded task resume transition (`BUG-0025`): validates task existence and that the
    /// source state is a genuinely resumable *live* state, then records a `task.resumed` journal
    /// event, commits the snapshot via the single state funnel, and enqueues for scheduling.
    ///
    /// Source-state matrix (each row is covered by a dedicated unit test below):
    ///
    /// | 源状态 | 处置 |
    /// |---|---|
    /// | `snap.archived == true` | 拒绝，错误文案「已归档，请先取消归档」（保留 `BUG-0025` 既有语义） |
    /// | `stage == Some(TaskStage::Closed)` | 拒绝「已关闭任务不可 resume，请使用 re-open 入口」，不写 `task.resumed`、不 `enqueue` |
    /// | `status.is_terminal()`（`Succeeded` / `Failed` / `Stopped`） | 拒绝，同上文案与副作用约束 |
    /// | 可恢复活状态（`Created` / `Queued` / `Running` / `Waiting` / `Blocked` / `ReadyForReview` 且 `stage != Closed`） | 允许，写 `task.resumed` + commit + enqueue |
    ///
    /// Terminality is read through `TaskStatus::is_terminal()` (never a hand-written enum
    /// expansion) so new terminal statuses cannot silently drift out of the gate.
    ///
    /// All validation runs **before** `store.append`, so a rejected resume leaves the Journal with
    /// zero new `task.resumed` entries and never mutates `TaskSchedulerState.active` / queue.
    ///
    /// 若业务需重开已关闭任务，应走独立 reopen 入口（actions 目前在
    /// `create.rs::reuse_or_reopen_session` 的 `task.reopened` 路径），resume 不承担该语义。
    pub fn resume_task_by_actor(
        self: &Arc<Self>,
        task_id: &str,
        actor: &str,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        // Single authoritative Task FSM transition guard (`BUG-0025` A2):
        // validates archived / Closed / terminal state via `task_fsm_op` BEFORE any side effect.
        ha_operators::fsm::evaluate_task_transition(
            &snap,
            ha_operators::fsm::TaskOp::Resume,
            &ha_operators::fsm::TaskOpContext::default(),
        )
        .map_err(KernelError::Invalid)?;
        let mut m = BTreeMap::new();
        m.insert("resumedBy".into(), Value::String(actor.to_string()));
        m.insert(
            "previousStatus".into(),
            Value::String(format!("{:?}", snap.status)),
        );
        self.store
            .append(&self.store.journal_path(task_id), "task.resumed", m)?;
        self.commit_task_state_and_broadcast(
            task_id,
            "task.resumed",
            json!({ "taskId": task_id, "actor": actor }),
        );
        self.enqueue(task_id)?;
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    /// Standard guarded task reopen transition: validates that the task is in a closed/terminal
    /// non-archived state via `task_fsm_op::evaluate_task_transition(TaskOp::Reopen)` BEFORE any
    /// side effect, then appends `task.reopened`, commits the snapshot, and enqueues for scheduling.
    pub fn reopen_task_by_actor(
        self: &Arc<Self>,
        task_id: &str,
        actor: &str,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = {
            let st = self.read_scheduler();
            let mut s = st
                .tasks
                .get(task_id)
                .map(|v| v.as_ref().clone())
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
            s.status = Self::effective_task_status_in_state(&st, &s);
            s
        };
        let plan = ha_operators::fsm::evaluate_task_transition(
            &snap,
            ha_operators::fsm::TaskOp::Reopen,
            &ha_operators::fsm::TaskOpContext::default(),
        )
        .map_err(KernelError::Invalid)?;
        let mut m = BTreeMap::new();
        m.insert("reopenedBy".into(), Value::String(actor.to_string()));
        m.insert(
            "previousStatus".into(),
            Value::String(format!("{:?}", snap.status)),
        );
        self.store
            .append(&self.store.journal_path(task_id), plan.event_kind, m)?;
        self.commit_task_state_and_broadcast(
            task_id,
            plan.event_kind,
            json!({ "taskId": task_id, "actor": actor }),
        );
        self.enqueue(task_id)?;
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    pub(crate) fn persist_task_update(
        &self,
        task_id: &str,
        update: BTreeMap<String, Value>,
    ) -> Result<(), KernelError> {
        self.persist_task_update_with_broadcast(task_id, update, json!({ "taskId": task_id }))
    }

    pub(crate) fn persist_task_update_with_broadcast(
        &self,
        task_id: &str,
        update: BTreeMap<String, Value>,
        broadcast_payload: Value,
    ) -> Result<(), KernelError> {
        if !self.read_scheduler().tasks.contains_key(task_id) {
            return Err(KernelError::UnknownTask(task_id.to_string()));
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", update)?;
        self.commit_task_state_and_broadcast(task_id, "task.updated", broadcast_payload);
        Ok(())
    }

    pub(crate) fn defer_requeue_if_active(&self, task_id: &str) -> bool {
        let mut st = self.write_scheduler();
        if st.active.contains(task_id) {
            st.pending_requeue.insert(task_id.to_string());
            true
        } else {
            false
        }
    }

    pub(crate) fn apply_closed_task(
        &self,
        task_id: &str,
        snapshot: TaskSnapshot,
        abort_active: bool,
    ) {
        self.release_cache_slot(task_id);
        let agent_key_opt = snapshot.agent_key.clone();
        let (abort_tx, timer_removed, exec_txs, exec_changed) = {
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            let mut exec_pool = self.write_exec_pool();
            st.tasks.insert(task_id.to_string(), Arc::new(snapshot));
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
            let timer_removed = Self::cancel_timers_for_task_in_state(&mut exec_pool, task_id);
            let (exec_txs, exec_changed) = Self::cancel_managed_exec_for_task_in_state(
                &mut exec_pool,
                task_id,
                "任务已关闭，终止关联托管命令",
            );
            let tx = if abort_active {
                st.active.remove(task_id);
                st.abort_txs.remove(task_id)
            } else {
                None
            };
            if let Some(ref ak) = agent_key_opt {
                Self::refresh_agent_idle_since_in_state(&mut st, &exec_pool, ak, None);
            }
            (tx, timer_removed, exec_txs, exec_changed)
        };
        for tx in exec_txs {
            if let Err(_closed) = tx.send(true) {}
        }
        if timer_removed {
            self.save_pending_timers();
        }
        if exec_changed {
            self.save_managed_exec_jobs();
        }
        if let Some(tx) = abort_tx {
            if let Err(_closed) = tx.send(true) {}
        }
    }

    /// Match scheduler lock order. A new owner cannot be queued between a
    /// completed transition and removal of the previous owner's queue entry.
    pub(crate) fn commit_turn_transition(
        &self,
        task_id: &str,
        transition: impl FnOnce(&dyn ha_types::JournalSink) -> Result<TaskSnapshot, KernelError>,
    ) -> Result<(), KernelError> {
        let mut st = self.write_scheduler();
        self.store.with_task_journal(task_id, |journal| {
            let snapshot = transition(journal)?;
            self.release_cache_slot_if_terminal(task_id, &snapshot);
            st.tasks.insert(task_id.into(), Arc::new(snapshot));
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            let mut mailbox = self.write_mailbox();
            Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
            Ok(())
        })?
    }
}


fn wake_task_via_chip(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    input_text: &str,
    reopen_reason: &str,
    progress_note: Option<&str>,
    source: &str,
    delivery_event_id: Option<&str>,
) -> Result<bool, KernelError> {
    use ha_operators::subjects::s4_execution::{s4_task_wakeup, TaskWakeupContext, TaskWakeupRequest};
    use pipeline_runtime::ontology::CompositeChip;
    let clean_ev = delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let task_exists = rt.read_scheduler().tasks.contains_key(task_id);
    let already_persisted_in_input = match clean_ev {
        Some(ev_id) if task_exists => rt.has_persisted_task_input_event(task_id, ev_id),
        _ => false,
    };
    let admitted = {
        let st = rt.read_scheduler();
        let ctx = TaskWakeupContext {
            snapshot: st.tasks.get(task_id).map(|v| v.as_ref()),
            is_active: st.active.contains(task_id),
            already_persisted_in_input,
            delivery_event_id: clean_ev,
        };
        let out = s4_task_wakeup()
            .run(
                &ctx,
                TaskWakeupRequest {
                    task_id,
                    reopen_reason,
                    progress_note,
                    source,
                },
            )
            .map_err(KernelError::Invalid)?;
        out
    };

    rt.apply_admitted_task_wakeup(&admitted, input_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn active_followup_and_goal_amend_insert_pending_requeue() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "active-requeue-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "Active requeue test".into(),
                    directive: "Initial goal".into(),
                    project_id: Some("proj-requeue".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-requeue:explicit".into()),
                    agent_key: Some("proj-requeue:explicit".into()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id;

        // Mark task active to simulate an in-flight turn.
        rt.write_scheduler().active.insert(tid.clone());
        rt.deliver_followup_input_with_delivery_id(&tid, "active followup", vec![], Some("ev-fu-1"))
            .await
            .expect("deliver followup while active");
        assert!(
            rt.read_scheduler().pending_requeue.contains(&tid),
            "deliver_followup_input_with_delivery_id must insert active task into pending_requeue"
        );

        rt.write_scheduler().pending_requeue.remove(&tid);
        rt.amend_task_goal_portfolio(
            &tid,
            (ha_types::GoalPatchMode::Append, "active goal amend", None),
            ha_types::GoalPortfolioPatchMeta::default(),
            vec![],
            (Some("ev-amend-1"), true),
        )
        .await
        .expect("amend goal while active");
        assert!(
            rt.read_scheduler().pending_requeue.contains(&tid),
            "amend_task_goal_portfolio(emit_task_input=true) must insert active task into pending_requeue"
        );

        rt.write_scheduler().active.remove(&tid);
        let _ignored = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_live_turn_context_step_persists_interactive_mode_and_throttles_readonly_disk_writes() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "live-ctx-step-tm-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "TM Live Step".into(),
                    directive: "Inspect frame".into(),
                    project_id: Some("p1".into()),
                    agent_key: Some("p1:explicit".into()),
                    initial_owner: Some("p1:explicit".into()),
                    creator_id: Some("user".into()),
                    interactive_mode: Some(ha_types::InteractiveMode::TechMaster),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create tm task");
        let tid = created.snapshot.task_id.clone();
        let msgs = vec![
            ha_types::ModelMessage {
                role: ha_types::MessageRole::System,
                content: "tm sys".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ha_types::ModelMessage {
                role: ha_types::MessageRole::User,
                content: "Inspect frame".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];

        // flush_to_disk=false updates hot RAM LRU without rewriting disk.
        rt.save_live_turn_context_step(
            &tid,
            &Default::default(),
            (
                "p1:explicit",
                ConsoleAgentRole::Explicit,
                Some(ha_types::InteractiveMode::TechMaster),
                None,
            ),
            (0, 1, 0, 0),
            &msgs,
            false,
        );
        assert!(rt.has_live_turn_context(&tid));
        assert!(
            !rt.live_turn_context_path(&tid).exists(),
            "throttled intermediate readonly step must stay in RAM LRU without disk rewrite"
        );

        // flush_to_disk=true persists interactiveMode to disk and reloads cleanly on cold runtime.
        rt.save_live_turn_context_step(
            &tid,
            &Default::default(),
            (
                "p1:explicit",
                ConsoleAgentRole::Explicit,
                Some(ha_types::InteractiveMode::TechMaster),
                None,
            ),
            (0, 1, 0, 0),
            &msgs,
            true,
        );
        let raw_disk = std::fs::read_to_string(rt.live_turn_context_path(&tid)).unwrap();
        assert!(
            raw_disk.contains("\"interactiveMode\": \"tech_master\"")
                || raw_disk.contains("\"interactiveMode\":\"tech_master\""),
            "disk JSON must include interactiveMode: {raw_disk}"
        );
        drop(rt);

        let cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt2 = KernelRuntime::new(cfg2, true);
        let snap2 = rt2.get_task(&tid).unwrap().snapshot;
        let holder = "p1:explicit".to_string();
        let (assembled, _layout, _) = rt2
            .assemble_turn_context(&tid, &snap2, &holder, ConsoleAgentRole::Explicit)
            .expect("assemble_turn_context after cold reload");
        assert_eq!(assembled[0].content, "tm sys");
        let loaded = rt2
            .take_live_turn_context(&tid)
            .expect("cold runtime must load persisted TechMaster LiveTurnContext");
        assert_eq!(
            loaded.interactive_mode,
            Some(ha_types::InteractiveMode::TechMaster)
        );

        let _ignored = std::fs::remove_dir_all(&dir);
    }
}
