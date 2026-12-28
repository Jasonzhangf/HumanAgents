use super::*;
use std::sync::Arc;

/// Terminal data for one managed execution job completion.
pub(crate) struct ManagedExecCompletionInput<'a> {
    pub job_id: &'a str,
    pub next_status: ManagedExecStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub output_preview: Option<String>,
    pub error: Option<String>,
    pub file_changes_recorded: usize,
}

impl KernelRuntime {
    pub(crate) fn complete_managed_exec_job(self: &Arc<Self>, input: ManagedExecCompletionInput) {
        let ManagedExecCompletionInput {
            job_id,
            next_status,
            exit_code,
            duration_ms,
            output_preview,
            error,
            file_changes_recorded,
        } = input;
        let task_id_opt = {
            let mut st = self.write_exec_pool();
            st.managed_exec_abort_txs.remove(job_id);
            st.managed_exec_timeout_txs.remove(job_id);
            let Some(job) = st.managed_exec_jobs.get_mut(job_id) else {
                return;
            };
            if evaluate_managed_exec_transition(job.status, next_status).is_err() {
                return;
            }
            let tid = job.task_id.clone();
            job.status = next_status;
            job.finished_at = Some(chrono::Utc::now().to_rfc3339());
            job.duration_ms = Some(duration_ms);
            job.exit_code = exit_code;
            job.output_preview = output_preview;
            job.error = error;
            job.file_changes_recorded = file_changes_recorded;
            job.delivered = ha_operators::fsm::evaluate_managed_exec_status_policy(next_status)
                .map(|p| p.initial_delivered_on_enter)
                .unwrap_or(false);
            Some(tid)
        };
        let Some(task_id) = task_id_opt else {
            return;
        };
        self.save_managed_exec_jobs();
        self.bump_tasks_version();
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": task_id,
                "managedExecCompleted": job_id,
                "status": next_status,
            }),
        );
        self.evaluate_and_dispatch_managed_exec_delivery(&task_id, false, true);
    }

    pub(crate) fn evaluate_and_dispatch_managed_exec_delivery(
        self: &Arc<Self>,
        task_id: &str,
        coalesce_window_elapsed: bool,
        drain_if_queued: bool,
    ) -> bool {
        enum DeliveryCommitPlan {
            None,
            Dropped,
            Queued { batch_ids: Vec<String>, event_id: String, should_drain: bool, },
            AppendedOnly {
                batch_ids: Vec<String>,
                event_id: String,
            },
        }

        let _delivery_guard = self
            .managed_exec_delivery_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let (
            mut batch,
            remaining_running,
            wait_all_policy,
            task_active_running,
            cached_snap,
            has_timer,
        ) = {
            let sched = self.read_scheduler();
            let active = sched.active.contains(task_id);
            let snap = sched.tasks.get(task_id).cloned();
            drop(sched);
            let exec = self.read_exec_pool();
            let batch: Vec<ManagedExecJobRecord> = exec
                .managed_exec_jobs
                .values()
                .filter(|j| j.task_id == task_id && j.status.is_terminal() && !j.delivered)
                .cloned()
                .collect();
            let remaining_running = exec
                .managed_exec_jobs
                .values()
                .filter(|j| j.task_id == task_id && j.status == ManagedExecStatus::Running)
                .count();
            let wait_all_policy = exec.managed_exec_jobs.values().any(|j| {
                j.task_id == task_id
                    && Self::is_managed_exec_pending(j)
                    && j.wake_policy == ManagedExecWakePolicy::All
            });
            let has_timer = exec.managed_exec_coalesce_timers.contains_key(task_id);
            (
                batch,
                remaining_running,
                wait_all_policy,
                active,
                snap,
                has_timer,
            )
        };

        if batch.is_empty() {
            if has_timer {
                if let Some(h) = self
                    .write_exec_pool()
                    .managed_exec_coalesce_timers
                    .remove(task_id)
                {
                    h.abort();
                }
            }
            return false;
        }
        batch.sort_by(|a, b| {
            a.started_at
                .cmp(&b.started_at)
                .then_with(|| a.job_id.cmp(&b.job_id))
        });

        let base_snap = match cached_snap {
            Some(s) => Some(s),
            None => self.store.rebuild_task_snapshot(task_id).map(Arc::new),
        };
        let task_terminal_or_archived = base_snap.as_ref().is_none_or(|s| {
            s.archived || s.stage == Some(TaskStage::Closed) || s.status.is_terminal()
        });
        let task_paused = base_snap.as_ref().is_some_and(|s| {
            let st = self.read_scheduler();
            Self::is_task_inference_paused_in_state(&st, s)
        });

        let facts = ManagedExecDeliveryFacts {
            task_terminal_or_archived,
            task_active_running,
            task_paused,
            has_other_running_jobs: remaining_running > 0,
            wait_all_policy,
            coalesce_window_elapsed,
        };
        let action = match evaluate_managed_exec_delivery(facts) {
            Ok(a) => a,
            Err(err) => {
                eprintln!("[managed_exec] delivery table error for {task_id}: {err}");
                return false;
            }
        };

        let plan = match action {
            ManagedExecDeliveryAction::BufferWaitAll => DeliveryCommitPlan::None,
            ManagedExecDeliveryAction::DropTaskTerminal => {
                let mut st = self.write_exec_pool();
                if let Some(h) = st.managed_exec_coalesce_timers.remove(task_id) {
                    h.abort();
                }
                for rec in &batch {
                    if let Some(j) = st.managed_exec_jobs.get_mut(&rec.job_id) {
                        j.delivered = true;
                    }
                }
                DeliveryCommitPlan::Dropped
            }
            ManagedExecDeliveryAction::BufferCoalesceWindow => {
                let mut st = self.write_exec_pool();
                if !st.managed_exec_coalesce_timers.contains_key(task_id) {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let delay_ms = self.managed_exec_coalesce_window_ms.load(Ordering::Relaxed);
                        let rt = Arc::clone(self);
                        let tid = task_id.to_string();
                        let timer_handle = handle.spawn(async move {
                            if delay_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            }
                            {
                                let mut st = rt.write_exec_pool();
                                st.managed_exec_coalesce_timers.remove(&tid);
                            }
                            rt.evaluate_and_dispatch_managed_exec_delivery(&tid, true, true);
                        });
                        st.managed_exec_coalesce_timers
                            .insert(task_id.to_string(), timer_handle.abort_handle());
                    }
                }
                DeliveryCommitPlan::None
            }
            ManagedExecDeliveryAction::DeliverMidturnInput
            | ManagedExecDeliveryAction::DeliverAndHoldPaused
            | ManagedExecDeliveryAction::DeliverAndWakeNow => {
                let (event_id, notice) =
                    format_managed_exec_batch_notice(&batch, remaining_running);
                let batch_ids: Vec<String> = batch.iter().map(|j| j.job_id.clone()).collect();
                let still_live_batch = {
                    let st = self.read_exec_pool();
                    batch_ids.iter().any(|jid| {
                        st.managed_exec_jobs.get(jid).is_some_and(|j| {
                            !j.delivered
                                && ha_operators::fsm::evaluate_managed_exec_status_policy(j.status)
                                    .is_ok_and(|p| p.requires_delivery_wakeup)
                        })
                    })
                };
                if !still_live_batch {
                    let mut st = self.write_exec_pool();
                    for jid in &batch_ids {
                        if let Some(j) = st.managed_exec_jobs.get_mut(jid) {
                            let no_wakeup =
                                ha_operators::fsm::evaluate_managed_exec_status_policy(j.status)
                                    .is_ok_and(|p| !p.requires_delivery_wakeup);
                            if no_wakeup {
                                j.delivered = true;
                            }
                        }
                    }
                    DeliveryCommitPlan::Dropped
                } else {

                let input_res = self.store.with_task_journal(task_id, |journal| {
                    let task = journal
                        .rebuild_task_snapshot(task_id)
                        .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.into()))?;
                    if task.archived
                        || task.stage == Some(TaskStage::Closed)
                        || task.status.is_terminal()
                    {
                        return Ok::<Option<ha_types::TaskSnapshot>, ha_types::KernelError>(None);
                    }
                    if !task.consumed_delivery_ids.iter().any(|ev| ev == &event_id) {
                        let (input, _) = crate::task_lifecycle::task_input_fields(
                            &notice,
                            "managed_exec",
                            false,
                            Some(&event_id),
                        )?;
                        journal.append(&journal.journal_path(task_id), "task.input", input)?;
                    }
                    Ok(journal.rebuild_task_snapshot(task_id))
                });

                match input_res {
                    Ok(Ok(None)) => {
                        let mut st = self.write_exec_pool();
                        if let Some(h) = st.managed_exec_coalesce_timers.remove(task_id) {
                            h.abort();
                        }
                        for jid in &batch_ids {
                            if let Some(j) = st.managed_exec_jobs.get_mut(jid) {
                                j.delivered = true;
                            }
                        }
                        DeliveryCommitPlan::Dropped
                    }
                    Ok(Ok(Some(fresh_after_input))) => {
                        let mut st = self.write_scheduler();
                        let mut exec = self.write_exec_pool();
                        if let Some(h) = exec.managed_exec_coalesce_timers.remove(task_id) {
                            h.abort();
                        }
                        let became_terminal = st.tasks.get(task_id).is_some_and(|s| {
                            s.archived
                                || s.stage == Some(TaskStage::Closed)
                                || s.status.is_terminal()
                        });
                        if became_terminal {
                            for jid in &batch_ids {
                                if let Some(j) = exec.managed_exec_jobs.get_mut(jid) {
                                    j.delivered = true;
                                }
                            }
                            DeliveryCommitPlan::Dropped
                        } else {
                            let now_active = st.active.contains(task_id);
                            let now_paused =
                                Self::is_task_inference_paused_in_state(&st, &fresh_after_input);
                            let mut queued_now = false;
                            let mut commit_failed = false;

                            if action == ManagedExecDeliveryAction::DeliverAndWakeNow
                                && !now_active
                                && !now_paused
                            {
                                let already_queued = st.queue.iter().any(|q| q == task_id);
                                if !already_queued {
                                    let is_shared =
                                        Self::is_shared_main_session_task(&fresh_after_input);
                                    match ha_operators::fsm::task_fsm_op::pending_wake_plan(
                                        &fresh_after_input,
                                        is_shared,
                                        true,
                                        false,
                                    ) {
                                        Ok(Some(wake_plan)) => {
                                            match self.store.with_task_journal(task_id, |journal| {
                                                crate::task_lifecycle::append_queue_plan(
                                                    journal,
                                                    task_id,
                                                    wake_plan,
                                                    &event_id,
                                                )
                                            }) {
                                                Ok(Ok(queued_snap)) => {
                                                    crate::task_lifecycle::publish_queued(
                                                        &mut st,
                                                        task_id,
                                                        queued_snap,
                                                    );
                                                    queued_now = true;
                                                }
                                                Ok(Err(err)) | Err(err) => {
                                                    eprintln!(
                                                        "[managed_exec] failed to queue task {task_id}: {err}"
                                                    );
                                                    commit_failed = true;
                                                }
                                            }
                                        }
                                        Ok(None) => {
                                            st.tasks.insert(task_id.to_string(), Arc::new(fresh_after_input));
                                        }
                                        Err(err) => {
                                            eprintln!(
                                                "[managed_exec] wake plan error for {task_id}: {err}"
                                            );
                                            commit_failed = true;
                                        }
                                    }
                                } else {
                                    st.tasks.insert(task_id.to_string(), Arc::new(fresh_after_input));
                                }
                            } else {
                                let prev_waiting = st
                                    .tasks
                                    .get(task_id)
                                    .is_some_and(|s| s.status == TaskStatus::Waiting);
                                let awaits_human = fresh_after_input.pending_approval.is_some()
                                    || fresh_after_input.stage == Some(TaskStage::WaitingUser);
                                st.tasks.insert(task_id.to_string(), Arc::new(fresh_after_input));
                                if !awaits_human
                                    && (now_active
                                        || (action == ManagedExecDeliveryAction::DeliverMidturnInput
                                            && prev_waiting))
                                {
                                    st.pending_requeue.insert(task_id.to_string());
                                }
                            }

                            if commit_failed {
                                DeliveryCommitPlan::None
                            } else {
                                for jid in &batch_ids {
                                    if let Some(j) = exec.managed_exec_jobs.get_mut(jid) {
                                        j.delivered = true;
                                        j.delivery_event_id = Some(event_id.clone());
                                    }
                                }
                                if queued_now {
                                    DeliveryCommitPlan::Queued {
                                        batch_ids,
                                        event_id,
                                        should_drain: drain_if_queued,
                                    }
                                } else {
                                    DeliveryCommitPlan::AppendedOnly {
                                        batch_ids,
                                        event_id,
                                    }
                                }
                            }
                        }
                    }
                    Ok(Err(err)) | Err(err) => {
                        eprintln!("[managed_exec] failed to deliver batch for {task_id}: {err}");
                        DeliveryCommitPlan::None
                    }
                }
                }
            }
        };

        match plan {
            DeliveryCommitPlan::None => false,
            DeliveryCommitPlan::Dropped => {
                self.save_managed_exec_jobs();
                self.bump_tasks_version();
                false
            }
            DeliveryCommitPlan::AppendedOnly {
                batch_ids,
                event_id,
            } => {
                self.save_managed_exec_jobs();
                self.bump_tasks_version();
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "taskId": task_id,
                        "managedExecDelivered": batch_ids,
                        "deliveryEventId": event_id,
                    }),
                );
                false
            }
            DeliveryCommitPlan::Queued {
                batch_ids,
                event_id,
                should_drain,
            } => {
                self.save_managed_exec_jobs();
                self.bump_tasks_version();
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "taskId": task_id,
                        "managedExecDelivered": batch_ids,
                        "deliveryEventId": event_id,
                        "woken": true,
                    }),
                );
                if should_drain {
                    self.drain_queue();
                }
                true
            }
        }
    }

    pub(crate) fn restore_managed_exec_jobs_on_boot(&self) -> HashSet<String> {
        let Ok(Some(items)) = self.managed_exec_jobs_table().read_optional() else {
            return HashSet::new();
        };
        let now_str = chrono::Utc::now().to_rfc3339();
        let mut mutated = false;
        let mut pending_task_ids = HashSet::new();
        {
            let mut st = self.write_exec_pool();
            for mut rec in items {
                if rec.status == ManagedExecStatus::Running {
                    if let Err(err) = ha_operators::fsm::apply_managed_exec_transition(
                        &mut rec.status,
                        ManagedExecStatus::InterruptedByRestart,
                    ) {
                        eprintln!("[ha-runtime][managed_exec] restart recovery transition failed: {err}");
                    }
                    rec.finished_at = Some(now_str.clone());
                    rec.error = Some(
                        "后台托管命令因服务重启中断，子进程已随旧守护进程退出（非业务逻辑故障）。若是只读或幂等命令，请直接重跑并继续验证，勿为此调用 ask.agent 阻塞任务。"
                            .to_string(),
                    );
                    mutated = true;
                }
                if !rec.delivered {
                    pending_task_ids.insert(rec.task_id.clone());
                }
                st.managed_exec_jobs.insert(rec.job_id.clone(), rec);
            }
        }
        if mutated {
            self.save_managed_exec_jobs();
        }
        pending_task_ids
    }

    pub(crate) fn flush_recovered_managed_exec_deliveries(
        self: &Arc<Self>,
        drain_if_queued: bool,
    ) -> bool {
        let task_ids: Vec<String> = {
            let st = self.read_exec_pool();
            let mut ids: HashSet<String> = HashSet::new();
            for j in st.managed_exec_jobs.values() {
                if !j.delivered && j.status.is_terminal() {
                    ids.insert(j.task_id.clone());
                }
            }
            let mut sorted: Vec<String> = ids.into_iter().collect();
            sorted.sort();
            sorted
        };
        let mut any_queued = false;
        for tid in task_ids {
            if self.evaluate_and_dispatch_managed_exec_delivery(&tid, true, drain_if_queued) {
                any_queued = true;
            }
        }
        any_queued
    }
}
