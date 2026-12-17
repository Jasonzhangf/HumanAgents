use super::*;

fn task_input_fields(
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

impl KernelRuntime {
    /// Lock in scheduler order. An ask, stop, replacement timer or pause cannot
    /// slip between reading the persisted Task and committing its wake.
    pub(crate) fn commit_timer_wake(
        &self, id: &str, timer_id: &str, notice: &str,
    ) -> Result<PatrolTickOutcome, KernelError> {
        use ha_operators::fsm::{
            evaluate_timer_fire_admission, TimerFireAdmissionAction, TimerFireAdmissionFacts,
            TIMER_IDLE_DEBOUNCE_SECS,
        };
        use PatrolTickOutcome::*;
        let mut drop_persist = false;
        let outcome = {
            let mut st = self.write_state();
            let Some(holder_agent) = st.pending_timers.get(timer_id).map(|r| r.holder_agent.clone()) else {
                return Ok(Inactive);
            };
            // The write lock opens its journal with create=true. A timer is never a Task creator.
            if !self.store.journal_path(id).try_exists()? {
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
                let (holder_busy, idle_secs) =
                    Self::refresh_agent_idle_since_in_state(&mut st, &holder_agent, Some(id));
                let task_active = st.active.contains(id);
                let agent_busy = holder_busy || task_active;
                if task_active {
                    Self::mark_agent_busy_in_state(&mut st, &holder_agent);
                }
                let action = evaluate_timer_fire_admission(TimerFireAdmissionFacts {
                    timer_present: true,
                    target_inactive_or_delivered,
                    agent_paused,
                    agent_busy,
                    idle_debounce_satisfied: idle_secs >= TIMER_IDLE_DEBOUNCE_SECS,
                })
                .map_err(KernelError::Invalid)?;
                match action {
                    TimerFireAdmissionAction::DropInactive => {
                        drop_persist = st.pending_timers.remove(timer_id).is_some();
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
                        drop_persist = st.pending_timers.remove(timer_id).is_some();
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
            let st = self.read_state();
            let upstream = st.tasks.get(task_id);
            st.tasks
                .values()
                .filter(|task| {
                    !task.archived
                        && matches!(task.status, TaskStatus::Queued | TaskStatus::Created)
                        && !Self::is_task_inference_paused_in_state(&st, task)
                        && task.depends_on.iter().any(|dependency| dependency == task_id)
                        && !st.active.contains(&task.task_id)
                        && !st.queue.iter().any(|q| q == &task.task_id)
                        && ha_operators::dag_sched_op::evaluate_dependency_wait_edge_in_scope(
                            upstream,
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
        let mut st = self.write_state();
        if st.active.contains(task_id) {
            return Ok(false);
        }
        if st.queue.iter().any(|id| id == task_id) {
            return Ok(true);
        }
        commit_queue_transition(self, &mut st, task_id).inspect_err(|err| {
            self.report_admission_error(task_id, StartFailure::Requeue, err);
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
        if trimmed.is_empty() || !self.read_state().tasks.contains_key(task_id) {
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
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = st.tasks.get_mut(task_id) {
                t.progress_note = Some(clipped.clone());
                t.updated_at = chrono::Utc::now().to_rfc3339();
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "progressNote": clipped }),
        );
    }

    /// Single canonical table-driven entry point for appending `"task.input"` to a task journal.
    /// Classifies `source` via `TASK_INPUT_SOURCE_TABLE`, stamps `"source"` / `"isHumanOrigin"`,
    /// and mirrors human-origin inputs into `chat.message` when not already recorded so every
    /// platform/client displays the exact same user input.
    pub(crate) fn record_task_input(
        &self,
        task_id: &str,
        text: &str,
        source: &str,
        raw_user_text: Option<&str>,
        images: &[ImageAttachment],
        use_directive_field: bool,
    ) -> Result<ha_types::JournalEntry, KernelError> {
        match self.record_task_input_with_event_id(
            task_id,
            text,
            source,
            raw_user_text,
            images,
            use_directive_field,
            None,
        )? {
            Some(entry) => Ok(entry),
            None => Err(KernelError::Invalid("duplicate deliveryEventId".into())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_task_input_with_delivery_id(
        &self,
        task_id: &str,
        text: &str,
        source: &str,
        raw_user_text: Option<&str>,
        images: &[ImageAttachment],
        use_directive_field: bool,
        delivery_event_id: Option<&str>,
    ) -> Result<ha_types::JournalEntry, KernelError> {
        match self.record_task_input_with_event_id(
            task_id,
            text,
            source,
            raw_user_text,
            images,
            use_directive_field,
            delivery_event_id,
        )? {
            Some(entry) => Ok(entry),
            None => Err(KernelError::Invalid("duplicate deliveryEventId".into())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_task_input_with_event_id(
        &self,
        task_id: &str,
        text: &str,
        source: &str,
        raw_user_text: Option<&str>,
        images: &[ImageAttachment],
        use_directive_field: bool,
        delivery_event_id: Option<&str>,
    ) -> Result<Option<ha_types::JournalEntry>, KernelError> {
        let clean_ev = delivery_event_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(ev_id) = clean_ev {
            let already_consumed_in_projection = self
                .read_state()
                .tasks
                .get(task_id)
                .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == ev_id));
            let already_persisted_in_input = self
                .store
                .replay(&self.store.journal_path(task_id))
                .iter()
                .any(|entry| {
                    entry.kind == "task.input"
                        && entry.data.get("deliveryEventId").and_then(Value::as_str)
                            == Some(ev_id)
                });
            if already_consumed_in_projection || already_persisted_in_input {
                return Ok(None);
            }
        }
        let (mut inp, mirror_to_chat) = task_input_fields(text, source, use_directive_field, clean_ev)?;
        if let Some(raw) = raw_user_text.map(str::trim).filter(|s| !s.is_empty()) {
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
            let mirror_text = raw_user_text
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| text.trim());
            if !mirror_text.is_empty() || !images.is_empty() {
                if let Some(snap) = self.get_task(task_id).map(|t| t.snapshot) {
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
                            self.append_chat(
                                "user",
                                mirror_text,
                                Some(agent_key),
                                Some(task_id),
                                images,
                            );
                        }
                    }
                }
            }
        }
        if clean_ev.is_some() {
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state().tasks.insert(task_id.to_string(), rebuilt);
            }
        }
        Ok(Some(entry))
    }

    #[cfg(test)]
    pub(crate) fn wake_task_with_input(
        self: &Arc<Self>,
        task_id: &str,
        input_text: &str,
        reopen_reason: &str,
        progress_note: Option<&str>,
    ) -> Result<bool, KernelError> {
        self.wake_task_with_input_with_source(
            task_id,
            input_text,
            reopen_reason,
            progress_note,
            "comm_send",
        )
    }

    pub(crate) fn wake_task_with_input_with_source(
        self: &Arc<Self>,
        task_id: &str,
        input_text: &str,
        reopen_reason: &str,
        progress_note: Option<&str>,
        source: &str,
    ) -> Result<bool, KernelError> {
        self.wake_task_with_correlated_input(
            task_id,
            input_text,
            reopen_reason,
            progress_note,
            source,
            None,
        )
    }

    pub(crate) fn has_persisted_task_input_event(&self, task_id: &str, ev_id: &str) -> bool {
        self.store
            .replay(&self.store.journal_path(task_id))
            .iter()
            .any(|entry| {
                entry.kind == "task.input"
                    && entry.data.get("deliveryEventId").and_then(Value::as_str) == Some(ev_id)
            })
    }

    /// Single-owner Task wakeup persistence helper called by `subjects::s4_execution` after
    /// `S4_TASK_WAKEUP` adjudicates the route.
    pub(crate) fn apply_admitted_task_wakeup(
        self: &Arc<Self>,
        admitted: &ha_types::AdmittedTaskWakeup,
        input_text: &str,
    ) -> Result<bool, KernelError> {
        if admitted.route == ha_types::TaskWakeupRoute::SkipDuplicate {
            return Ok(false);
        }
        let Some(ref task_ref) = admitted.task else {
            return Ok(false);
        };
        let task_id = task_ref.task_id();
        let jpath = self.store.journal_path(task_id);
        let spec = ha_operators::fsm::classify_task_input_source(
            Some(admitted.source),
            admitted.source == "steer",
            admitted.source == "answer",
        )?;

        let (is_active, is_queued, coalesce_decision) = if spec.coalesce_notification {
            let st = self.read_state();
            let active = st.active.contains(task_id);
            let queued = st.queue.iter().any(|q| q == task_id);
            let failed_status = st
                .tasks
                .get(task_id)
                .is_some_and(|t| t.status == TaskStatus::Failed);
            let decision = if active || queued || failed_status {
                ha_operators::fsm::NotificationWakeDecision::WakeNow
            } else {
                let window_ms = self
                    .notification_coalesce_window_ms
                    .load(std::sync::atomic::Ordering::Relaxed);
                let elapsed_ms = st
                    .last_notification_wake_at
                    .get(task_id)
                    .map(|t| t.elapsed().as_millis().min(u64::MAX as u128) as u64);
                ha_operators::fsm::evaluate_notification_wakeup_coalesce(
                    true,
                    window_ms,
                    elapsed_ms,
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

        if admitted.route == ha_types::TaskWakeupRoute::ReopenAndEnqueue && !defer_into_window {
            let mut reopen_data = BTreeMap::new();
            reopen_data.insert("reason".into(), Value::String(admitted.reopen_reason.clone()));
            self.store.append(&jpath, "task.reopened", reopen_data)?;
        }

        let appended = self.record_task_input_with_event_id(
            task_id,
            input_text,
            admitted.source,
            None,
            &[],
            false,
            admitted.delivery_event_id.as_deref(),
        )?;
        if appended.is_none() {
            return Ok(false);
        }

        if let Some(ref note) = admitted.progress_note {
            let mut upd = BTreeMap::new();
            upd.insert("progressNote".into(), Value::String(note.clone()));
            self.store.append(&jpath, "task.updated", upd)?;
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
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
            let mut st = self.write_state();
            Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
        }

        if self.defer_requeue_if_active(task_id) {
            Ok(true)
        } else {
            {
                let mut st = self.write_state();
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

    fn collect_live_descendants(&self, root_ids: &[String]) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut seen: HashSet<String> = root_ids.iter().cloned().collect();
        let mut bfs: VecDeque<String> = root_ids.iter().cloned().collect();
        let mut descendants = Vec::new();
        while let Some(pid) = bfs.pop_front() {
            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) {
                    continue;
                }
                if t.parent_task_id.as_deref() == Some(pid.as_str())
                    && seen.insert(t.task_id.clone())
                {
                    let is_live = st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Running
                                | TaskStatus::Queued
                                | TaskStatus::Created
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                        );
                    if is_live {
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
        let (txs, notifies) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queue.retain(|id| !id_set.contains(id));
            for id in &unique_ids {
                st.pending_requeue.remove(id);
                Self::cancel_coalesced_notification_wake_in_state(&mut st, id);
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
        for tx in txs {
            let _ = tx.send(true);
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
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            for id in &unique_ids {
                st.active.remove(id);
                st.abort_txs.remove(id);
                st.done_notifies.remove(id);
                st.pending_requeue.remove(id);
            }
        }
        let mut stopped = Vec::new();
        for tid in &unique_ids {
            let snap_before = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .get(tid)
                .cloned();
            let Some(snap_b) = snap_before else {
                continue;
            };
            let stop_summary = format!("任务「{}」已停止：{reason}", snap_b.title);
            commit_checkpoint(
                &self.store,
                tid,
                CommitCheckpointInput {
                    outcome: "stopped".into(),
                    summary: stop_summary.clone(),
                    turn_count: snap_b.turn_count,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: stop_summary.clone(),
                        purpose: Some(snap_b.title.clone()),
                        process: Some("停止本轮执行并写入收口 checkpoint".into()),
                        result: Some(stop_summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            )?;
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
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
            self.drain_queue();
        }
        Ok(self.get_task(task_id).unwrap())
    }

    /// Stop all live/queued tasks belonging to a specific agent (CEO, explicit, or implicit)
    /// AND automatically cascade-stop all of their descendant sub-agent tasks.
    pub async fn stop_agent_cascade(self: &Arc<Self>, agent_key: &str, reason: &str) -> Value {
        let stopped_intakes = self.cancel_active_intakes_for_agent(agent_key, reason);
        let root_ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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

    /// Global emergency brake: immediately halt ALL reasoning from CEO down through every
    /// project explicit agent, implicit agent, and sub-agent without re-triggering the queue.
    pub async fn stop_all_reasoning(self: &Arc<Self>, reason: &str) -> Value {
        let stopped_intakes = self.cancel_all_active_intakes(reason);
        let all_live_ids: Vec<String> = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queue.clear();
            st.pending_requeue.clear();
            for (_, handle) in st.pending_coalesced_wakes.drain() {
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
        if !stopped.is_empty() {
            let p = self.paused_tasks_path();
            if let Err(err) = ha_store::write_json_document(&p, &stopped) {
                eprintln!(
                    "[ha-runtime][task] failed to persist emergency-stopped task IDs to {}: {err}",
                    p.display()
                );
            }
        }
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
        })
    }

    pub(crate) fn paused_tasks_path(&self) -> std::path::PathBuf {
        self.config.data_root.join("paused-tasks.json")
    }

    pub(crate) fn live_turn_context_path(&self, task_id: &str) -> std::path::PathBuf {
        self.config
            .data_root
            .join("tasks")
            .join(task_id)
            .join("live-turn-context.json")
    }

    /// Persists a task's live turn message history directly to disk (`live-turn-context.json`)
    /// without cloning `messages` or holding a duplicate copy in `RuntimeState.live_turn_contexts`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn save_live_turn_context_disk_only(
        &self,
        task_id: &str,
        inbox: &crate::inbox::InboxNotices,
        holder: &str,
        role: ConsoleAgentRole,
        workspace_cwd: Option<&str>,
        checkpoint_count: usize,
        seen_journal_len: usize,
        messages: &[ha_types::ModelMessage],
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
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct LiveTurnContextRef<'a> {
            inbox: &'a crate::inbox::InboxNotices,
            holder: &'a str,
            role: ConsoleAgentRole,
            workspace_cwd: Option<&'a str>,
            checkpoint_count: usize,
            seen_journal_len: usize,
            messages: &'a [ha_types::ModelMessage],
        }
        let path = self.live_turn_context_path(task_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = LiveTurnContextRef {
            inbox,
            holder,
            role,
            workspace_cwd,
            checkpoint_count,
            seen_journal_len,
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
        // Evict any stale in-RAM copy since disk is now authoritative for this running turn.
        self.live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
    }

    /// Persists a task's live turn message history atomically on disk
    /// (`~/.humanagent/tasks/<task_id>/live-turn-context.json`) and keeps a hardware-adaptive
    /// bounded hot cache in memory (4 entries on compact devices, up to 48 on desktop).
    pub(crate) fn save_live_turn_context(&self, task_id: &str, mut ctx: LiveTurnContext) {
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
        if map.len() >= cap && !map.contains_key(task_id) {
            if let Some(evict_key) = map.keys().next().cloned() {
                map.remove(&evict_key);
            }
        }
        map.insert(task_id.to_string(), ctx);
    }

    /// Loads a saved live turn context from memory first, falling back to disk after a daemon restart.
    pub(crate) fn take_live_turn_context(&self, task_id: &str) -> Option<LiveTurnContext> {
        if let Some(ctx) = self
            .live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id)
        {
            return Some(ctx);
        }
        let path = self.live_turn_context_path(task_id);
        let raw = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str::<LiveTurnContext>(&raw).ok()
    }

    /// Clears persisted live turn context (called ONLY when a task ends terminally: Closed/Succeeded/Failed).
    pub(crate) fn clear_live_turn_context(&self, task_id: &str) {
        self.live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        let _ = std::fs::remove_file(self.live_turn_context_path(task_id));
    }

    /// Global resume: restarts all tasks frozen by `stop_all_reasoning` (or any remaining
    /// non-archived, non-closed `Stopped` tasks) in-place using their persisted `LiveTurnContext`.
    pub async fn resume_all_reasoning(self: &Arc<Self>) -> Value {
        let p = self.paused_tasks_path();
        let saved_ids: Vec<String> = std::fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        let mut target_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        {
            let st = self.read_state();
            for tid in saved_ids {
                if let Some(t) = st.tasks.get(&tid) {
                    if !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(
                            t.status,
                            TaskStatus::Stopped | TaskStatus::Waiting | TaskStatus::Queued
                        )
                        && seen.insert(tid.clone())
                    {
                        target_ids.push(tid);
                    }
                }
            }
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && t.status == TaskStatus::Stopped
                    && seen.insert(t.task_id.clone())
                {
                    target_ids.push(t.task_id.clone());
                }
            }
        }
        let _ = std::fs::remove_file(&p);
        let mut resumed: Vec<String> = Vec::new();
        for tid in target_ids {
            if self.enqueue(&tid).is_ok() {
                resumed.push(tid);
            }
        }
        self.broadcast_update("runtime.resumed_all", json!({ "resumedTaskIds": resumed }));
        json!({
            "ok": true,
            "resumedTaskIds": resumed,
            "count": resumed.len(),
        })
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
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
                corrected_directive.chars().take(120).collect::<String>()
            )),
        );
        upd.insert("stage".into(), Value::String("executing".into()));
        if let Some(id) = delivery_event_id {
            upd.insert("steerDeliveryEventId".into(), Value::String(id.to_owned()));
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", upd)?;

        self.record_task_input_with_event_id(
            task_id,
            corrected_directive,
            input_source,
            human.then_some(corrected_directive),
            &images,
            false,
            delivery_event_id,
        )?;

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

    pub(crate) fn cache_task_snapshot(&self, task_id: &str, snapshot: TaskSnapshot) {
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .insert(task_id.to_string(), snapshot);
    }

    /// Single authoritative task state commit funnel (`BUG-0017` / `BUG-0020`):
    /// rebuilds the `TaskSnapshot` from the append-only `ha-store` Journal, atomically updates
    /// `RuntimeState.tasks`, and broadcasts the SSE update event through one exit.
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
    /// zero new `task.resumed` entries and never mutates `RuntimeState.active` / queue.
    ///
    /// 若业务需重开已关闭任务，应走独立 reopen 入口（actions 目前在
    /// `create.rs::reuse_or_reopen_session` 的 `task.reopened` 路径），resume 不承担该语义。
    pub fn resume_task_by_actor(
        self: &Arc<Self>,
        task_id: &str,
        actor: &str,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = self
            .read_state()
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
            let st = self.read_state();
            let mut s = st
                .tasks
                .get(task_id)
                .cloned()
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
        if !self.read_state().tasks.contains_key(task_id) {
            return Err(KernelError::UnknownTask(task_id.to_string()));
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", update)?;
        self.commit_task_state_and_broadcast(task_id, "task.updated", broadcast_payload);
        Ok(())
    }

    pub(crate) fn defer_requeue_if_active(&self, task_id: &str) -> bool {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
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
        let agent_key_opt = snapshot.agent_key.clone();
        let (abort_tx, timer_removed) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.tasks.insert(task_id.to_string(), snapshot);
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
            let timer_removed = Self::cancel_timers_for_task_in_state(&mut st, task_id);
            let tx = if abort_active {
                st.active.remove(task_id);
                st.abort_txs.remove(task_id)
            } else {
                None
            };
            if let Some(ref ak) = agent_key_opt {
                Self::refresh_agent_idle_since_in_state(&mut st, ak, None);
            }
            (tx, timer_removed)
        };
        if timer_removed {
            self.save_pending_timers();
        }
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
    }

    /// Match scheduler lock order. A new owner cannot be queued between a
    /// completed transition and removal of the previous owner's queue entry.
    pub(crate) fn commit_turn_transition(
        &self,
        task_id: &str,
        transition: impl FnOnce(&dyn ha_types::JournalSink) -> Result<TaskSnapshot, KernelError>,
    ) -> Result<(), KernelError> {
        let mut st = self.write_state();
        self.store.with_task_journal(task_id, |journal| {
            let snapshot = transition(journal)?;
            st.tasks.insert(task_id.into(), snapshot);
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
            Ok(())
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    /// Build an isolated runtime rooted in a fresh temp dir, returning the dir for cleanup.
    fn isolated_runtime() -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ha-resume-gate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, false), dir)
    }

    /// Install a task directly with an explicit status/stage so the resume gate can be exercised
    /// against real `RuntimeState` truth (not a mocked return value).
    fn install_task(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        status: TaskStatus,
        stage: Option<TaskStage>,
    ) -> TaskSnapshot {
        let mut cm = BTreeMap::new();
        cm.insert("title".into(), Value::String(format!("Title {task_id}")));
        cm.insert("directive".into(), Value::String("directive".into()));
        cm.insert("projectId".into(), Value::String("p-gate".into()));
        let _ = rt.store.append(&rt.store.journal_path(task_id), "task.created", cm);
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": task_id,
            "title": format!("Title {task_id}"),
            "directive": "directive",
            "projectId": "p-gate",
            "status": status,
            "ownerEpoch": 0,
            "createdAt": chrono::Utc::now().to_rfc3339(),
            "updatedAt": chrono::Utc::now().to_rfc3339(),
        }))
        .expect("deserialize base task snapshot");
        snap.status = status;
        snap.stage = stage;
        rt.write_state().tasks.insert(task_id.to_string(), snap.clone());
        snap
    }

    fn resumed_event_count(rt: &Arc<KernelRuntime>, task_id: &str) -> usize {
        rt.read_task_journal_tail(task_id, 500)
            .iter()
            .filter(|e| e.kind == "task.resumed")
            .count()
    }

    fn queued_or_active(rt: &Arc<KernelRuntime>, task_id: &str) -> bool {
        let st = rt.read_state();
        st.active.contains(task_id) || st.queue.iter().any(|q| q == task_id)
    }

    /// Matrix row: `stage == Some(TaskStage::Closed)` is never resumable, and the rejection must
    /// happen before `store.append` — proven by zero `task.resumed` journal entries and no
    /// `state.active` / queue membership.
    #[tokio::test]
    async fn resume_rejects_closed_stage_without_journal_or_enqueue_side_effects() {
        let (rt, dir) = isolated_runtime();
        install_task(&rt, "task-closed-stage", TaskStatus::Succeeded, Some(TaskStage::Closed));

        // Repair the reporting window: the fake provider runtime is not draining, so any
        // enqueue would leave a visible queue marker — exactly what we assert must NOT happen.
        let err = rt
            .resume_task_by_actor("task-closed-stage", "user")
            .expect_err("closed stage must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("已关闭任务不可 resume") && msg.contains("re-open"),
            "rejection message must point at the re-open entry: {msg}"
        );

        assert_eq!(
            resumed_event_count(&rt, "task-closed-stage"),
            0,
            "rejected resume must not append task.resumed to the journal"
        );
        assert!(
            !queued_or_active(&rt, "task-closed-stage"),
            "rejected resume must not enter the queue or active set"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix row: `status.is_terminal()` (`Succeeded` / `Failed` / `Stopped`) is never resumable
    /// even when the stage was never set to `Closed`.
    #[tokio::test]
    async fn resume_rejects_terminal_status_without_journal_or_enqueue_side_effects() {
        let (rt, dir) = isolated_runtime();
        for (task_id, status) in [
            ("task-succeeded", TaskStatus::Succeeded),
            ("task-failed", TaskStatus::Failed),
            ("task-stopped", TaskStatus::Stopped),
        ] {
            install_task(&rt, task_id, status, Some(TaskStage::Executing));
            let err = rt
                .resume_task_by_actor(task_id, "user")
                .expect_err("terminal status must be rejected");
            assert!(
                err.to_string().contains("已关闭任务不可 resume"),
                "terminal-status rejection must carry the closed-task message: {err}"
            );
            assert_eq!(
                resumed_event_count(&rt, task_id),
                0,
                "{task_id}: rejected resume must not append task.resumed"
            );
            assert!(
                !queued_or_active(&rt, task_id),
                "{task_id}: rejected resume must not be enqueued"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix row: `archived == true` keeps its original rejection message.
    #[tokio::test]
    async fn resume_rejects_archived_task_preserving_original_message() {
        let (rt, dir) = isolated_runtime();
        let mut snap = install_task(&rt, "task-archived", TaskStatus::Queued, Some(TaskStage::Dispatching));
        snap.archived = true;
        rt.write_state().tasks.insert("task-archived".to_string(), snap);

        let err = rt
            .resume_task_by_actor("task-archived", "user")
            .expect_err("archived task must be rejected");
        assert!(
            err.to_string().contains("已归档") && err.to_string().contains("取消归档"),
            "archived rejection must preserve the original wording: {err}"
        );
        assert_eq!(resumed_event_count(&rt, "task-archived"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix row: a resumable live state keeps the original behaviour — `task.resumed` is written
    /// and the task is enqueued. This proves the terminal gate did not delete the legal path.
    #[tokio::test]
    async fn resume_allows_live_state_and_records_task_resumed() {
        let (rt, dir) = isolated_runtime();
        install_task(&rt, "task-live-queued", TaskStatus::Queued, Some(TaskStage::Dispatching));

        let projected = rt
            .resume_task_by_actor("task-live-queued", "user")
            .expect("live queued task must be resumable");
        assert_eq!(projected.snapshot.task_id, "task-live-queued");

        assert_eq!(
            resumed_event_count(&rt, "task-live-queued"),
            1,
            "legal resume must append exactly one task.resumed to the journal"
        );
        let snap = rt
            .read_state()
            .tasks
            .get("task-live-queued")
            .cloned()
            .expect("task must still be cached in RuntimeState");
        assert_ne!(
            snap.stage,
            Some(TaskStage::Closed),
            "legal resume must never mark the task closed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn projected_available_operations_and_reopen_match_fsm_source_of_truth() {
        let (rt, dir) = isolated_runtime();
        install_task(&rt, "task-stopped-fsm", TaskStatus::Stopped, Some(TaskStage::Closed));

        let proj_stopped = rt.get_task("task-stopped-fsm").unwrap();
        assert_eq!(proj_stopped.board_lane, ha_operators::fsm::BoardLane::Completed);
        let ops = &proj_stopped.available_operations;
        assert!(
            !ha_operators::fsm::is_task_op_enabled(ops, ha_operators::fsm::TaskOp::Resume),
            "Stopped task must advertise resume=false matching BUG-0025"
        );
        assert!(
            ha_operators::fsm::is_task_op_enabled(ops, ha_operators::fsm::TaskOp::Reopen),
            "Stopped task must advertise reopen=true"
        );
        assert!(
            ha_operators::fsm::is_task_op_enabled(ops, ha_operators::fsm::TaskOp::Archive),
            "Stopped task must advertise archive=true"
        );

        // Resume is refused, while explicit Reopen succeeds and moves task back to live lane
        assert!(rt.resume_task_by_actor("task-stopped-fsm", "user").is_err());
        let reopened = rt
            .reopen_task_by_actor("task-stopped-fsm", "user")
            .expect("explicit reopen on Stopped task must succeed");
        assert!(
            matches!(reopened.snapshot.status, TaskStatus::Queued | TaskStatus::Running),
            "reopened task must be live (Queued/Running), got {:?}",
            reopened.snapshot.status
        );
        assert!(
            matches!(
                reopened.board_lane,
                ha_operators::fsm::BoardLane::Waiting | ha_operators::fsm::BoardLane::Running
            ),
            "reopened task must land in live BoardLane, got {:?}",
            reopened.board_lane
        );
        assert!(
            ha_operators::fsm::is_task_op_enabled(
                &reopened.available_operations,
                ha_operators::fsm::TaskOp::Stop
            ),
            "Reopened live task must advertise stop=true"
        );
        assert!(
            !ha_operators::fsm::is_task_op_enabled(
                &reopened.available_operations,
                ha_operators::fsm::TaskOp::Reopen
            ),
            "Live task must advertise reopen=false"
        );
        assert!(
            rt.reopen_task_by_actor("task-stopped-fsm", "user").is_err(),
            "Reopen must be refused on an already live task"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn timer_wakes_parked_task_without_answering_a_question_or_bypassing_block() {
        let (rt, dir) = isolated_runtime();
        for id in ["parked", "human", "blocked", "stopped"] {
            install_task(&rt, id, TaskStatus::Waiting, Some(TaskStage::Executing));
            let path = rt.store.journal_path(id);
            rt.store.append(&path, "task.started", BTreeMap::new()).unwrap();
            // The journal may already reflect a new decision while the cache still says standby.
            match id {
                "human" | "blocked" => rt.store.append(&path, "task.waiting", BTreeMap::from([
                    ("askedBy".into(), json!(if id == "human" { "p-gate:explicit" } else { "p-gate:implicit" })),
                    ("question".into(), json!("Approve?")),
                ])),
                "stopped" => rt.store.append(&path, "task.closed", BTreeMap::from([
                    ("outcome".into(), json!("stopped")),
                ])),
                _ => rt.store.append(&path, "checkpoint", BTreeMap::from([
                    ("checkpointId".into(), json!("wait")),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("waiting for timer")),
                    ("taskStatus".into(), json!("waiting")),
                ])),
            }.unwrap();
            rt.schedule_timer("p-gate:implicit", Some(id.into()), 5, "timer test");
        }
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(6)).await;
        tokio::task::yield_now().await;
        // 30s continuous idle debounce: at 6s idle, parked timer has not fired yet.
        assert!(rt.has_pending_timer("parked"));
        tokio::time::advance(std::time::Duration::from_secs(25)).await;
        tokio::task::yield_now().await;
        assert!(rt.read_task_journal_tail("parked", 20).iter().any(|e| e.kind == "task.queued"));
        assert!(!rt.has_pending_timer("parked"));
        for id in ["parked", "human", "blocked", "stopped"] {
            let inputs = rt.read_task_journal_tail(id, 20).into_iter()
                .filter(|e| e.kind == "task.input").count();
            assert_eq!(inputs, usize::from(id == "parked"), "{id}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn park_for_timer(rt: &Arc<KernelRuntime>, id: &str) -> TimerScheduleRecord {
        let path = rt.store.journal_path(id);
        rt.store.append(&path, "task.created", BTreeMap::from([
            ("title".into(), json!(id)),
            ("directive".into(), json!("wait for timer")),
            ("projectId".into(), json!("p-gate")),
            ("agentKey".into(), json!("p-gate:implicit")),
            ("currentOwner".into(), json!("p-gate:implicit")),
        ])).unwrap();
        rt.store.append(&path, "task.started", BTreeMap::new()).unwrap();
        rt.store.append(&path, "checkpoint", BTreeMap::from([
            ("checkpointId".into(), json!("wait")),
            ("outcome".into(), json!("succeeded")),
            ("summary".into(), json!("waiting for timer")),
            ("taskStatus".into(), json!("waiting")),
        ])).unwrap();
        let snap = rt.store.rebuild_task_snapshot(id).unwrap();
        assert_eq!(snap.status, TaskStatus::Waiting);
        rt.write_state().tasks.insert(id.into(), snap);
        rt.schedule_timer("p-gate:implicit", Some(id.into()), 5, "retry")
    }

    async fn advance_timer(seconds: u64) {
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(seconds)).await;
        tokio::task::yield_now().await;
    }

    #[tokio::test(start_paused = true)]
    async fn timer_wakes_before_queued_dependent_on_same_agent() {
        let (rt, dir) = isolated_runtime();
        let id = "timer-upstream";
        let timer = park_for_timer(&rt, id);
        let downstream = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "dependent".into(),
            directive: "consume upstream result".into(),
            project_id: Some("p-gate".into()),
            agent_key: Some(timer.holder_agent.clone()),
            initial_owner: Some(timer.holder_agent.clone()),
            task_kind: Some(ha_types::TaskKind::Fast),
            depends_on: vec![id.into()],
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot.task_id;
        rt.enqueue(&downstream).unwrap();
        assert!(rt.read_state().queue.contains(&downstream));
        assert!(rt.is_agent_busy(&timer.holder_agent));
        let mut events = rt.subscribe_events();
        advance_timer(31).await;
        let starts = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut starts = Vec::new();
            while starts.len() < 2 {
                let event = events.recv().await.unwrap();
                if event["kind"] == "task.started" {
                    starts.push(event["data"]["taskId"].clone());
                }
            }
            starts
        }).await;
        let upstream = rt.read_task_journal_tail(id, 30);
        let dependent = rt.read_task_journal_tail(&downstream, 30);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(starts.unwrap(), [json!(id), json!(downstream)]);
        let wake = upstream.iter().position(|e| e.kind == "task.input" && e.data["deliveryEventId"] == timer.timer_id).unwrap();
        assert_eq!(upstream[wake..].iter().filter(|e| e.kind == "task.started").count(), 1);
        let done = upstream.iter().find(|e| e.kind == "task.closed").unwrap();
        let start = dependent.iter().find(|e| e.kind == "task.started").unwrap();
        assert!(done.ts <= start.ts);
    }

    #[tokio::test(start_paused = true)]
    async fn timer_retains_waiting_task_across_pause() {
        let (rt, dir) = isolated_runtime();
        let id = "timer-paused";
        let rec = park_for_timer(&rt, id);
        rt.pause_project("p-gate").await;
        advance_timer(6).await;
        assert!(rt.has_pending_timer(id));
        assert!(!rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.input"));
        rt.resume_project("p-gate");
        advance_timer(26).await;
        let journal = rt.read_task_journal_tail(id, 20);
        assert!(journal.iter().any(|e| e.kind == "task.input" && e.data["deliveryEventId"] == rec.timer_id));
        assert_eq!(journal.iter().filter(|e| e.kind == "task.queued").count(), 1);
        assert!(!rt.has_pending_timer(id));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn timer_retries_failed_queue_write_without_repeating_input() {
        let (rt, dir) = isolated_runtime();
        let id = "timer-recovery";
        let rec = park_for_timer(&rt, id);
        let events = |kind: &str| rt.read_task_journal_tail(id, 20).into_iter()
            .filter(|e| e.kind == kind).count();
        // Reproduce interruption after input persisted but before queue commit.
        rt.record_task_input_with_delivery_id(id, "retry", "timer", None, &[], false, Some(&rec.timer_id)).unwrap();
        let path = rt.store.journal_path(id);
        let original = std::fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&path, readonly).unwrap();
        advance_timer(30).await;
        std::fs::set_permissions(&path, original).unwrap();
        assert!(rt.read_state().pending_timers.contains_key(&rec.timer_id));
        assert_eq!(events("task.queued"), 0);
        advance_timer(6).await;
        assert_eq!(events("task.input"), 1);
        assert_eq!(events("task.queued"), 1);
        assert!(!rt.read_state().pending_timers.contains_key(&rec.timer_id));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn timer_missing_task_emits_error_without_creating_task() {
        let (rt, dir) = isolated_runtime();
        let mut events = rt.subscribe_events();
        rt.schedule_timer("p-gate:implicit", Some("missing".into()), 5, "missing task");
        advance_timer(6).await;
        assert!(!rt.store.task_dir("missing").exists());
        assert!(!rt.has_pending_timer("missing"));
        assert_eq!(events.try_recv().unwrap()["data"]["reason"], "runtime.requeue_failed");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn timer_exhausted_io_is_visible_and_task_can_resume() {
        let (rt, dir) = isolated_runtime();
        let id = "timer-failed";
        park_for_timer(&rt, id);
        let path = rt.store.journal_path(id);
        let original = std::fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&path, readonly).unwrap();
        let mut events = rt.subscribe_events();
        // Wait for the failure receipt, allowing the virtual clock to cover retry jitter.
        let event = tokio::time::timeout(std::time::Duration::from_secs(900), events.recv()).await;
        std::fs::set_permissions(&path, original).unwrap();
        assert!(!rt.has_pending_timer(id));
        assert_eq!(event.unwrap().unwrap()["data"]["reason"], "runtime.requeue_failed");
        let chat = rt.read_chat_history(Some("p-gate:explicit"));
        assert!(chat.iter().any(|e| e.data["taskId"] == id && e.data["eventCard"]["status"] == "failed"));
        assert!(!rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.queued"));
        rt.resume_task_by_actor(id, "user").unwrap();
        assert!(rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.queued"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn wake_task_with_input_reopens_and_enqueues_succeeded_task_without_stall() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "task-timer-succeeded",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );

        let woke = rt
            .wake_task_with_input(
                "task-timer-succeeded",
                "[内置定时器唤醒 tmr-test] 定时等待已到期",
                "timer.fired: tmr-test",
                Some("内置定时器 tmr-test 到期唤醒"),
            )
            .expect("wake_task_with_input must succeed");
        assert!(woke, "succeeded non-closed task must be reopened and enqueued");

        let snap = rt
            .read_state()
            .tasks
            .get("task-timer-succeeded")
            .cloned()
            .expect("task snapshot present");
        assert!(
            matches!(snap.status, TaskStatus::Queued | TaskStatus::Running),
            "woken task must transition cleanly from Succeeded -> Reopened -> Queued/Running, got {:?}",
            snap.status
        );
        let in_queue_or_active = {
            let st = rt.read_state();
            st.queue.iter().any(|id| id == "task-timer-succeeded")
                || st.active.contains("task-timer-succeeded")
        };
        assert!(
            in_queue_or_active,
            "woken task must enter runtime queue or active execution"
        );

        // Closed task must NOT be woken
        install_task(
            &rt,
            "task-timer-closed",
            TaskStatus::Succeeded,
            Some(TaskStage::Closed),
        );
        let woke_closed = rt
            .wake_task_with_input(
                "task-timer-closed",
                "should ignore",
                "timer.fired: tmr-closed",
                None,
            )
            .expect("closed check must succeed");
        assert!(!woke_closed, "closed task must never be woken");

        // `wake_dependency_dependents` must also wake `Created` (not just `Queued`) dependents
        let upstream = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Upstream".into(),
                    directive: "work".into(),
                    project_id: Some("proj-dep".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-dep:implicit".into()),
                    agent_key: Some("proj-dep:implicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let downstream = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Created downstream".into(),
                    directive: "wait".into(),
                    project_id: Some("proj-dep".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-dep:implicit".into()),
                    agent_key: Some("proj-dep:implicit".into()),
                    depends_on: vec![upstream.task_id.clone()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        assert_eq!(downstream.status, TaskStatus::Created);
        ha_operators::task_ops::task_close_op(
            &rt.store,
            &upstream.task_id,
            "user",
            &[ha_types::TaskAuthorityRole::Admin],
            "succeeded",
            Some("upstream done"),
        )
        .unwrap();
        let rebuilt_up = rt.store.rebuild_task_snapshot(&upstream.task_id).unwrap();
        rt.write_state().tasks.insert(upstream.task_id.clone(), rebuilt_up);
        rt.wake_dependency_dependents(&upstream.task_id).unwrap();
        let after_dep = rt.get_task(&downstream.task_id).unwrap().snapshot;
        assert!(
            matches!(
                after_dep.status,
                TaskStatus::Queued | TaskStatus::Running | TaskStatus::Succeeded
            ),
            "wake_dependency_dependents must enqueue and schedule Created dependents, got {:?}",
            after_dep.status
        );
        let scheduled_or_done = {
            let st = rt.read_state();
            st.queue.iter().any(|q| q == &downstream.task_id)
                || st.active.contains(&downstream.task_id)
                || after_dep.status == TaskStatus::Succeeded
        };
        assert!(
            scheduled_or_done,
            "wake_dependency_dependents must place Created dependent into queue/active or run it"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stop_task_uses_configured_timeout_and_preserves_abort_tx_on_timeout() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stop-timeout-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            stop_timeout_ms: Some(80),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Slow active task".into(),
                    directive: "run".into(),
                    project_id: Some("proj-stop".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-stop:explicit".into()),
                    agent_key: Some("proj-stop:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let (abort_tx, mut abort_rx) = tokio::sync::watch::channel(false);
        let done_notify = std::sync::Arc::new(tokio::sync::Notify::new());
        {
            let mut st = rt.write_state();
            st.active.insert(task.task_id.clone());
            st.abort_txs.insert(task.task_id.clone(), abort_tx);
            st.done_notifies
                .insert(task.task_id.clone(), done_notify.clone());
        }

        // First stop attempt times out after configured 80ms (~100ms elapsed, not 5000ms),
        // sends abort signal, and preserves abort_tx so retry remains possible.
        let started = std::time::Instant::now();
        let err = rt
            .stop_task_set_internal(
                std::slice::from_ref(&task.task_id),
                "steered",
                false,
                false,
            )
            .await
            .unwrap_err();
        let elapsed = started.elapsed();
        assert!(
            matches!(err, KernelError::Invalid(ref msg) if msg.contains("停止失败")),
            "expected stop timeout error, got: {err:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(1000),
            "stop must use configured 80ms timeout rather than hardcoded 5s; elapsed={elapsed:?}"
        );
        assert!(*abort_rx.borrow_and_update(), "abort_tx must have signaled true");
        assert!(
            rt.read_state().abort_txs.contains_key(&task.task_id),
            "abort_tx must be preserved in state when stop times out"
        );

        // When the turn completes during retry, stop succeeds and cleans abort_tx.
        let done_clone = done_notify.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            done_clone.notify_waiters();
        });
        let stopped = rt
            .stop_task_set_internal(
                std::slice::from_ref(&task.task_id),
                "steered",
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(stopped, vec![task.task_id.clone()]);
        assert!(!rt.read_state().abort_txs.contains_key(&task.task_id));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn timer_defers_while_busy_resets_30s_idle_debounce_and_fires_after_continuous_idle() {
        let (rt, dir) = isolated_runtime();
        let id = "timer-idle-debounce";
        let rec = park_for_timer(&rt, id);

        // Advance 15s idle, then mark agent busy via another active task -> resets idle timer!
        advance_timer(15).await;
        assert!(rt.has_pending_timer(id));
        let busy_task = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "busy sibling".into(),
            directive: "keep agent busy".into(),
            project_id: Some("p-gate".into()),
            agent_key: Some(rec.holder_agent.clone()),
            initial_owner: Some(rec.holder_agent.clone()),
            task_kind: Some(ha_types::TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        {
            let mut st = rt.write_state();
            st.active.insert(busy_task.task_id.clone());
            KernelRuntime::mark_agent_busy_in_state(&mut st, &rec.holder_agent);
        }

        // At t = 25s (still busy): must NOT fire.
        advance_timer(10).await;
        assert!(rt.has_pending_timer(id));
        assert!(!rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.queued"));

        // Finish busy work at t = 25s -> idle clock starts from t = 25s.
        {
            let mut st = rt.write_state();
            st.active.remove(&busy_task.task_id);
            let closed = ha_operators::task_ops::task_close_with_delivery_op(
                &rt.store,
                &busy_task.task_id,
                "admin",
                &[],
                "succeeded",
                Some("done"),
                None,
            ).unwrap();
            st.tasks.insert(busy_task.task_id.clone(), closed);
            KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &rec.holder_agent, None);
        }

        // Advance 20s (t = 45s, only 20s idle since busy ended < 30s): MUST STILL DEFER!
        advance_timer(20).await;
        assert!(rt.has_pending_timer(id));
        assert!(!rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.queued"));

        // Advance 11s more (31s continuous idle >= 30s): now FIRES!
        advance_timer(11).await;
        assert!(!rt.has_pending_timer(id));
        assert!(rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.queued"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn turn_end_handoff_cancels_bound_pending_timer_so_delivered_task_is_never_rewoken() {
        let (rt, dir) = isolated_runtime();
        let explicit = "p-gate:explicit".to_string();
        let implicit = "p-gate:implicit".to_string();
        let parent = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "Parent".into(),
            directive: "Delegate".into(),
            project_id: Some("p-gate".into()),
            agent_key: Some(explicit.clone()),
            initial_owner: Some(explicit.clone()),
            creator_id: Some("user".into()),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let child = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "Child with stale timer".into(),
            directive: "Finish and hand off".into(),
            project_id: Some("p-gate".into()),
            parent_task_id: Some(parent.task_id.clone()),
            agent_key: Some(implicit.clone()),
            initial_owner: Some(implicit.clone()),
            creator_id: Some(explicit.clone()),
            task_kind: Some(ha_types::TaskKind::Simple),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        rt.schedule_timer(&implicit, Some(child.task_id.clone()), 5, "stale wait");
        assert!(rt.has_pending_timer(&child.task_id));

        let end_res = rt.handle_kernel_tool(
            &child.task_id,
            &child,
            &implicit,
            &ha_types::ToolCall {
                call_id: "c-end".into(),
                name: "turn.end".into(),
                arguments: BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                    ("summary".into(), json!("Delivered")),
                ]),
            },
            &[],
        ).await.unwrap();
        assert!(end_res.ok, "{}", end_res.output);
        assert!(!rt.has_pending_timer(&child.task_id), "turn.end must cancel bound timers");

        advance_timer(40).await;
        let child_after = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        assert_eq!(child_after.status, TaskStatus::ReadyForReview);
        assert!(!rt.read_task_journal_tail(&child.task_id, 20).iter().any(|e| {
            e.kind == "task.input" && e.data.get("source").and_then(|v| v.as_str()) == Some("timer")
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn timer_wakes_multi_hop_dependency_chain_on_same_agent() {
        let (rt, dir) = isolated_runtime();
        let id = "timer-root-chain";
        let timer = park_for_timer(&rt, id);
        let hop1 = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "hop1".into(),
            directive: "depends on timer root".into(),
            project_id: Some("p-gate".into()),
            agent_key: Some(timer.holder_agent.clone()),
            initial_owner: Some(timer.holder_agent.clone()),
            task_kind: Some(ha_types::TaskKind::Fast),
            depends_on: vec![id.into()],
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot.task_id;
        let hop2 = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "hop2".into(),
            directive: "depends on hop1".into(),
            project_id: Some("p-gate".into()),
            agent_key: Some(timer.holder_agent.clone()),
            initial_owner: Some(timer.holder_agent.clone()),
            task_kind: Some(ha_types::TaskKind::Fast),
            depends_on: vec![hop1.clone()],
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot.task_id;
        rt.enqueue(&hop1).unwrap();
        rt.enqueue(&hop2).unwrap();

        advance_timer(31).await;
        assert!(!rt.has_pending_timer(id), "2-hop downstream chain must not deadlock root timer");
        assert!(rt.read_task_journal_tail(id, 20).iter().any(|e| e.kind == "task.queued"));
        let _ = std::fs::remove_dir_all(&dir);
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
    let task_exists = rt.read_state().tasks.contains_key(task_id);
    let already_persisted_in_input = match clean_ev {
        Some(ev_id) if task_exists => rt.has_persisted_task_input_event(task_id, ev_id),
        _ => false,
    };
    let admitted = {
        let st = rt.read_state();
        let ctx = TaskWakeupContext {
            snapshot: st.tasks.get(task_id),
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
