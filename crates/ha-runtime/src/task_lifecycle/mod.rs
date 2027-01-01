// @evolution:slow-bedrock
//! Owns task admission, queue draining, and active execution resource cleanup.
//! `create`, `queries`, and `transitions` provide lifecycle operations around `drain_queue`.
//! Schedules execution into `turn_loop`; domain transitions and journal persistence
//! remain with `ha-operators` and `ha-store`.
use super::*;
use ha_operators::fsm::task_fsm_op::{pending_wake_plan, StartFailure};
use ha_operators::fsm::{evaluate_task_transition, TaskOp, TaskOpContext};

mod create;
mod dead_upstream;
mod queries;
mod transitions;

pub use create::CreateTrustLevel;
pub(crate) use create::{SessionDeliveryRequest, SessionDeliveryWakeMode};
pub(crate) use transitions::task_input_fields;

pub(crate) struct ActiveTaskGuard {
    rt: Arc<KernelRuntime>,
    task_id: String,
    done: Arc<Notify>,
}

enum QueueCommitOutcome {
    Queued(TaskSnapshot),
    RefreshedNotQueueable(TaskSnapshot),
    Unchanged,
}

pub(crate) const DELIVERY_CAS_MAX_ATTEMPTS: usize = 3;

pub(crate) fn run_delivery_cas_retry<C, T>(
    rt: &KernelRuntime,
    ctx: &mut C,
    task_id: &str,
    context: &str,
    mut op: impl FnMut(&mut C, usize) -> Result<T, KernelError>,
    mut on_conflict: impl FnMut(&mut C),
) -> Result<T, KernelError> {
    let mut last_cas_err: Option<KernelError> = None;
    for attempt in 1..=DELIVERY_CAS_MAX_ATTEMPTS {
        match op(ctx, attempt) {
            Ok(val) => return Ok(val),
            Err(err @ KernelError::CasConflict { .. }) => {
                on_conflict(ctx);
                if attempt < DELIVERY_CAS_MAX_ATTEMPTS {
                    eprintln!(
                        "[ha-runtime][delivery_cas] retrying {context} for {task_id} after CAS conflict (attempt {attempt}/{DELIVERY_CAS_MAX_ATTEMPTS}): {err}"
                    );
                    last_cas_err = Some(err);
                    continue;
                }
                let msg = format!(
                    "{context} CAS exhausted for {task_id} after {DELIVERY_CAS_MAX_ATTEMPTS} attempts: {err}"
                );
                eprintln!("ERROR: {msg}");
                rt.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": task_id,
                        "reason": "delivery_cas_exhausted",
                        "message": msg,
                    }),
                );
                return Err(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_cas_err.unwrap_or_else(|| {
        KernelError::Invalid(format!("{context} CAS retry loop exited unexpectedly for {task_id}"))
    }))
}

fn commit_queue_transition(
    rt: &KernelRuntime,
    st: &mut TaskSchedulerState,
    id: &str,
) -> Result<bool, KernelError> {
    let cached = st.tasks.get(id).ok_or_else(|| KernelError::UnknownTask(id.into()))?;
    let pending = st.pending_requeue.contains(id);
    // Boot normalization and local pause/archival may already prohibit scheduling.
    if !pending {
        let ctx = TaskOpContext {
            is_paused: KernelRuntime::is_task_inference_paused_in_state(st, cached),
            ..Default::default()
        };
        if evaluate_task_transition(cached, TaskOp::Enqueue, &ctx).is_err() {
            return Ok(false);
        }
    }
    let outcome = rt.store.with_task_journal(id, |journal| {
        let current = journal.rebuild_task_snapshot(id)
            .ok_or_else(|| KernelError::UnknownTask(id.into()))?;
        let epoch_changed = current.owner_epoch != cached.owner_epoch;
        if epoch_changed {
            match ha_operators::fsm::evaluate_queue_epoch_mismatch(
                current.current_owner == cached.current_owner,
                current.owner_epoch > cached.owner_epoch,
                current.status,
                current.stage,
            ) {
                ha_operators::fsm::QueueEpochMismatchDisposition::RejectCasConflict => {
                    return Err(KernelError::CasConflict {
                        task_id: id.into(),
                        expected: cached.owner_epoch,
                        actual: current.owner_epoch,
                    });
                }
                ha_operators::fsm::QueueEpochMismatchDisposition::AbsorbAlreadyQueued => {
                    return Ok(QueueCommitOutcome::Queued(current));
                }
                ha_operators::fsm::QueueEpochMismatchDisposition::ReconcileWithCurrent => {}
            }
        }
        let paused = KernelRuntime::is_task_inference_paused_in_state(st, &current);
        let plan = if pending {
            let Some(plan) = pending_wake_plan(
                &current,
                KernelRuntime::is_shared_main_session_task(&current),
                rt.has_unconsumed_midturn_input(id),
                paused,
            ).map_err(KernelError::Invalid)? else {
                return Ok(if epoch_changed {
                    QueueCommitOutcome::RefreshedNotQueueable(current)
                } else {
                    QueueCommitOutcome::Unchanged
                });
            };
            plan
        } else {
            let ctx = TaskOpContext { is_paused: paused, ..Default::default() };
            let Ok(plan) = evaluate_task_transition(&current, TaskOp::Enqueue, &ctx) else {
                return Ok(if epoch_changed {
                    QueueCommitOutcome::RefreshedNotQueueable(current)
                } else {
                    QueueCommitOutcome::Unchanged
                });
            };
            plan
        };
        append_queue_plan(journal, id, plan, "pending_requeue_after_turn")
            .map(QueueCommitOutcome::Queued)
    })??;
    st.pending_requeue.remove(id);
    match outcome {
        QueueCommitOutcome::Queued(queued) => {
            publish_queued(st, id, queued);
            Ok(true)
        }
        QueueCommitOutcome::RefreshedNotQueueable(fresh) => {
            st.tasks.insert(id.into(), Arc::new(fresh));
            Ok(false)
        }
        QueueCommitOutcome::Unchanged => Ok(false),
    }
}

pub(crate) fn append_queue_plan(
    journal: &dyn ha_types::JournalSink,
    id: &str,
    mut plan: ha_operators::fsm::TaskTransitionPlan,
    reason: &str,
) -> Result<TaskSnapshot, KernelError> {
    let path = journal.journal_path(id);
    let snapshot = || journal.rebuild_task_snapshot(id)
        .ok_or_else(|| KernelError::UnknownTask(id.into()));
    if plan.op == TaskOp::Reopen {
        journal.append(&path, plan.event_kind, BTreeMap::from([("reason".into(), json!(reason))]))?;
        plan = evaluate_task_transition(&snapshot()?, TaskOp::Enqueue, &TaskOpContext::default())
            .map_err(KernelError::Invalid)?;
    }
    journal.append(&path, plan.event_kind, BTreeMap::new())?;
    let queued = snapshot()?;
    if queued.status != plan.next_status {
        return Err(KernelError::Invalid(format!("unconfirmed queue transition for {id}")));
    }
    Ok(queued)
}

pub(crate) fn publish_queued(st: &mut TaskSchedulerState, id: &str, queued: TaskSnapshot) {
    st.tasks.insert(id.into(), Arc::new(queued));
    if !st.queue.iter().any(|queued_id| queued_id == id) {
        st.queue.push_back(id.into());
    }
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        let (requeued, idle_agent_with_queue, coalesce_delay) = {
            let mut st = self.rt.write_scheduler();
            let mut mailbox = self.rt.write_mailbox();
            st.active.remove(&self.task_id);
            st.abort_txs.remove(&self.task_id);
            st.done_notifies.remove(&self.task_id);
            mailbox
                .last_notification_wake_at
                .insert(self.task_id.clone(), Instant::now());
            let agent_key_opt = st
                .tasks
                .get(&self.task_id)
                .and_then(|t| t.agent_key.clone());
            let had_pending_requeue = st.pending_requeue.contains(&self.task_id);
            let turn_yielded_or_closed = st.tasks.get(&self.task_id).is_some_and(|t| {
                t.status == TaskStatus::Waiting
                    || t.status.is_terminal()
                    || t.stage == Some(TaskStage::Closed)
            });
            let (has_unconsumed_any, has_unconsumed_immediate) =
                if had_pending_requeue && turn_yielded_or_closed {
                    let any = self.rt.has_unconsumed_midturn_input(&self.task_id);
                    let immediate = any && self.rt.has_unconsumed_immediate_input(&self.task_id);
                    (any, immediate)
                } else {
                    (false, false)
                };
            let requeue_action = ha_operators::fsm::task_fsm_op::evaluate_post_turn_requeue_policy(
                ha_operators::fsm::task_fsm_op::PostTurnRequeueFacts {
                    had_pending_requeue,
                    turn_yielded_or_closed,
                    has_unconsumed_any,
                    has_unconsumed_immediate,
                },
            )
            .unwrap_or(ha_operators::fsm::task_fsm_op::PostTurnRequeueAction::WakeNow);
            // Keep the pending signal on IO failure for a later enqueue retry.
            let (requeued, coalesce_delay) = match requeue_action {
                ha_operators::fsm::task_fsm_op::PostTurnRequeueAction::Drop => (false, None),
                ha_operators::fsm::task_fsm_op::PostTurnRequeueAction::ClearPendingAndDrop => {
                    st.pending_requeue.remove(&self.task_id);
                    (false, None)
                }
                ha_operators::fsm::task_fsm_op::PostTurnRequeueAction::CoalesceOrWake => {
                    let window_ms = if self.rt.skip_recovery {
                        0
                    } else {
                        self.rt
                            .bedrock_tunables()
                            .turn_loop
                            .notification_coalesce_window_ms
                    };
                    let has_other_live_children = st.tasks.values().any(|child| {
                        !child.archived
                            && child.parent_task_id.as_deref() == Some(self.task_id.as_str())
                            && !matches!(
                                child.stage,
                                Some(TaskStage::Closed | TaskStage::ReadyForReview)
                            )
                            && !child.status.is_terminal()
                    });
                    match ha_operators::fsm::evaluate_notification_wakeup_coalesce(
                        true,
                        window_ms,
                        Some(0),
                        has_other_live_children,
                    ) {
                        ha_operators::fsm::NotificationWakeDecision::CoalesceUntil {
                            delay_ms,
                        } => {
                            st.pending_requeue.remove(&self.task_id);
                            (false, Some(delay_ms))
                        }
                        ha_operators::fsm::NotificationWakeDecision::WakeNow => {
                            match commit_queue_transition(&self.rt, &mut st, &self.task_id) {
                                Ok(queued) => (queued, None),
                                Err(err) => {
                                    self.rt.report_admission_error_locked(
                                        &mut st,
                                        &self.task_id,
                                        StartFailure::Requeue,
                                        &err,
                                    );
                                    (false, None)
                                }
                            }
                        }
                    }
                }
                ha_operators::fsm::task_fsm_op::PostTurnRequeueAction::WakeNow => {
                    KernelRuntime::cancel_coalesced_notification_wake_in_state(
                        &mut mailbox,
                        &self.task_id,
                    );
                    match commit_queue_transition(&self.rt, &mut st, &self.task_id) {
                        Ok(queued) => (queued, None),
                        Err(err) => {
                            self.rt.report_admission_error_locked(
                                &mut st,
                                &self.task_id,
                                StartFailure::Requeue,
                                &err,
                            );
                            (false, None)
                        }
                    }
                }
            };
            let idle_agent = if let Some(ak) = agent_key_opt {
                let exec_pool = self.rt.read_exec_pool();
                KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &exec_pool, &ak, None);
                drop(exec_pool);
                let is_user_facing =
                    ha_operators::fsm::lookup_role_policy_for_key(&ak, None, false)
                        .can_emit_user_chat;
                let still_active = st.active.iter().any(|aid| {
                    st.tasks
                        .get(aid)
                        .map(|t| ha_operators::fsm::effective_runtime_slot(t) == ak.as_str())
                        .unwrap_or(false)
                });
                let has_queued = mailbox.queued_prompts.iter().any(|q| q.agent_key == ak);
                if is_user_facing && !still_active && has_queued && !requeued {
                    Some(ak)
                } else {
                    None
                }
            } else {
                None
            };
            (requeued, idle_agent, coalesce_delay)
        };
        self.done.notify_waiters();
        if let Some(delay_ms) = coalesce_delay {
            self.rt
                .schedule_coalesced_notification_wake(&self.task_id, delay_ms);
        }
        if requeued {
            self.rt.drain_queue();
        }
        if let Some(ak) = idle_agent_with_queue {
            if let Some(handle) = self.rt.inference_runtime_handle() {
                let rt = Arc::clone(&self.rt);
                handle.spawn(async move {
                    rt.flush_queued_prompts_if_agent_idle(&ak).await;
                });
            }
        }
    }
}

impl KernelRuntime {
    pub(crate) fn cancel_coalesced_notification_wake_in_state(
        st: &mut MailboxHubState,
        task_id: &str,
    ) {
        if let Some(handle) = st.pending_coalesced_wakes.remove(task_id) {
            handle.abort();
        }
        st.pending_wave_wake_parents.remove(task_id);
    }

    /// Tail-child flush: when the last live child settles or enters ReadyForReview,
    /// flush the parent's pending 60s notification coalesce window immediately.
    pub(crate) fn flush_parent_coalesced_wake_if_last_child(
        self: &Arc<Self>,
        parent_task_id: &str,
    ) {
        let should_flush = {
            let (has_pending_coalesced, has_pending_wave) = {
                let mailbox = self.read_mailbox();
                (
                    mailbox.pending_coalesced_wakes.contains_key(parent_task_id),
                    mailbox.pending_wave_wake_parents.contains(parent_task_id),
                )
            };
            if !has_pending_coalesced && !has_pending_wave {
                false
            } else {
                let st = self.read_scheduler();
                let is_live_child = |child: &Arc<TaskSnapshot>| {
                    !child.archived
                        && child.parent_task_id.as_deref() == Some(parent_task_id)
                        && !matches!(
                            child.stage,
                            Some(TaskStage::Closed | TaskStage::ReadyForReview)
                        )
                        && !child.status.is_terminal()
                };
                let flush_coalesced =
                    has_pending_coalesced && !st.tasks.values().any(is_live_child);
                let flush_wave = has_pending_wave
                    && !st.tasks.values().any(|child| {
                        is_live_child(child)
                            && child.parent_wake_policy == Some(ha_types::ManagedExecWakePolicy::All)
                            && child.subagent_role != Some(ha_types::SubagentRole::Reviewer)
                    });
                flush_coalesced || flush_wave
            }
        };
        if !should_flush {
            return;
        }
        let enqueued = {
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, parent_task_id);
            let usable = st.tasks.get(parent_task_id).is_some_and(|p| {
                !p.archived && p.stage != Some(TaskStage::Closed) && !p.status.is_terminal()
            });
            if !usable
                || st.active.contains(parent_task_id)
                || st.queue.iter().any(|q| q == parent_task_id)
            {
                false
            } else {
                mailbox
                    .last_notification_wake_at
                    .insert(parent_task_id.to_string(), Instant::now());
                drop(mailbox);
                st.pending_requeue.insert(parent_task_id.to_string());
                match commit_queue_transition(self, &mut st, parent_task_id) {
                    Ok(queued) => {
                        if !queued {
                            st.pending_requeue.remove(parent_task_id);
                        }
                        queued
                    }
                    Err(err) => {
                        st.pending_requeue.remove(parent_task_id);
                        self.report_admission_error_locked(
                            &mut st,
                            parent_task_id,
                            StartFailure::Requeue,
                            &err,
                        );
                        false
                    }
                }
            }
        };
        if enqueued {
            self.drain_queue();
        }
    }

    pub(crate) fn schedule_coalesced_notification_wake(
        self: &Arc<Self>,
        task_id: &str,
        delay_ms: u64,
    ) {
        let Some(handle) = self.inference_runtime_handle() else {
            let queued = {
                let mut st = self.write_scheduler();
                let mut mailbox = self.write_mailbox();
                Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
                mailbox
                    .last_notification_wake_at
                    .insert(task_id.to_string(), Instant::now());
                drop(mailbox);
                st.pending_requeue.insert(task_id.to_string());
                match commit_queue_transition(self, &mut st, task_id) {
                    Ok(queued) => {
                        if !queued {
                            st.pending_requeue.remove(task_id);
                        }
                        queued
                    }
                    Err(err) => {
                        st.pending_requeue.remove(task_id);
                        self.report_admission_error_locked(
                            &mut st,
                            task_id,
                            StartFailure::Requeue,
                            &err,
                        );
                        false
                    }
                }
            };
            if queued {
                self.drain_queue();
            }
            return;
        };

        let mut st = self.write_mailbox();
        if st.pending_coalesced_wakes.contains_key(task_id) {
            return;
        }
        let rt = Arc::clone(self);
        let tid = task_id.to_string();
        let join = handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            let should_wake = rt.has_unconsumed_midturn_input(&tid);
            let enqueued = {
                let mut st = rt.write_scheduler();
                let mut mailbox = rt.write_mailbox();
                mailbox.pending_coalesced_wakes.remove(&tid);
                if !should_wake {
                    st.pending_requeue.remove(&tid);
                    false
                } else {
                    let is_busy_or_closed = st.active.contains(&tid)
                        || st.queue.iter().any(|q| q == &tid)
                        || st.tasks.get(&tid).is_none_or(|t| {
                            t.archived || t.stage == Some(TaskStage::Closed)
                        });
                    if is_busy_or_closed {
                        false
                    } else {
                        mailbox
                            .last_notification_wake_at
                            .insert(tid.clone(), Instant::now());
                        drop(mailbox);
                        st.pending_requeue.insert(tid.clone());
                        match commit_queue_transition(&rt, &mut st, &tid) {
                            Ok(queued) => {
                                if !queued {
                                    st.pending_requeue.remove(&tid);
                                }
                                queued
                            }
                            Err(err) => {
                                st.pending_requeue.remove(&tid);
                                rt.report_admission_error_locked(
                                    &mut st,
                                    &tid,
                                    StartFailure::Requeue,
                                    &err,
                                );
                                false
                            }
                        }
                    }
                }
            };
            if enqueued {
                rt.drain_queue();
            }
        });
        st.pending_coalesced_wakes
            .insert(task_id.to_string(), join.abort_handle());
    }
}

impl KernelRuntime {
    pub(crate) fn reserve_direct_turn(self: &Arc<Self>, task_id: &str)
        -> Result<(ActiveTaskGuard, u64, watch::Receiver<bool>), KernelError>
    {
        let mut st = self.write_scheduler();
        let epoch = st.tasks.get(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?.owner_epoch;
        if st.done_notifies.contains_key(task_id) || !st.active.insert(task_id.into()) {
            return Err(KernelError::Invalid(format!("task {task_id} already active")));
        }
        st.active_started_at
            .insert(task_id.to_string(), chrono::Utc::now());
        if let Some(ak) = st.tasks.get(task_id).and_then(|t| t.agent_key.clone()) {
            Self::mark_agent_busy_in_state(&mut st, &ak);
        }
        let (tx, rx) = watch::channel(false);
        let done = Arc::new(Notify::new());
        st.abort_txs.insert(task_id.into(), tx);
        st.done_notifies.insert(task_id.into(), done.clone());
        Ok((ActiveTaskGuard { rt: self.clone(), task_id: task_id.into(), done }, epoch, rx))
    }

    /// DAG `depends_on` + `writeScope` mutex + bottleneck-first two-level concurrency scheduler.
    pub(crate) fn drain_queue(self: &Arc<Self>) {
        if self.is_restarting_freeze() {
            return;
        }
        let mut dependency_write_failures = HashSet::new();
        let startup_gate_paused = self
            .read_scheduler()
            .startup_inference_gate
            .paused;
        loop {
            // Minimum worker concurrency floor is ALWAYS 2 (never 0 or 1), so nodes never deadlock.
            // Never auto-freeze or throttle inference based on provider health.
            let effective_max =
                ha_operators::fsm::evaluate_effective_worker_concurrency(self.effective_max_concurrency());
            let (picked_with_abort, failed_dep_blocks, preempt_txs, backoff_wakes) = {
                let cfg = self.read_config();
                let mut st = self.write_scheduler();
                let mut backoff_wakes: Vec<(String, std::time::Duration)> = Vec::new();
                let now_inst = Instant::now();
                let is_control_plane_role = |key: &str| {
                    ha_operators::fsm::lookup_role_policy_for_key(key, None, false)
                        .is_control_plane_slot
                };
                // Control-plane orchestrators (CEO & Project Explicit) NEVER count toward worker
                // concurrency caps and NEVER queue behind workers. `st.active` is the atomic
                // reservation set, so claimed tasks count before their async runtime persists
                // `task.started`; waiting/blocked tasks are not active reservations.
                // Background maintenance singletons (`global:patrol` + `global:memory`) share
                // a separate dynamic `<= 2` background budget (`BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE`)
                // that yields to foreground active tasks.
                let mut worker_active_count = 0usize;
                let mut active_memory_audit_count = 0usize;
                let mut fg_worker_active_count = 0usize;
                let mut bg_maintenance_active_count = 0usize;
                let mut active_online_by_proj: HashMap<String, usize> = HashMap::new();
                let mut active_top_implicit_by_proj: HashMap<String, usize> = HashMap::new();
                for aid in &st.active {
                    if let Some(t) = st.tasks.get(aid) {
                        if ha_operators::task_ops::is_task_active_or_scheduled(t) {
                            if t.is_memory_background() {
                                active_memory_audit_count += 1;
                            }
                            let slot = ha_operators::fsm::effective_runtime_slot(t);
                            let pol = ha_operators::fsm::lookup_role_policy_for_key(
                                slot,
                                t.policy_subagent_role(),
                                t.is_design_member(),
                            );
                            let slot_class = ha_operators::fsm::classify_scheduler_slot(
                                pol.is_control_plane_slot || is_control_plane_role(slot),
                                pol.base_role,
                                t.is_memory_background(),
                            );
                            if slot_class
                                != ha_operators::fsm::SchedulerSlotClass::BackgroundMaintenance
                            {
                                let pkey = ha_types::canonical_project_id(
                                    t.project_id
                                        .as_deref()
                                        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                                )
                                .to_string();
                                *active_online_by_proj.entry(pkey.clone()).or_insert(0) += 1;
                                if slot_class != ha_operators::fsm::SchedulerSlotClass::ControlPlane
                                {
                                    worker_active_count += 1;
                                    fg_worker_active_count += 1;
                                    if pol.profile == ha_operators::fsm::RoleProfileId::Implicit {
                                        *active_top_implicit_by_proj.entry(pkey).or_insert(0) += 1;
                                    }
                                }
                            } else {
                                worker_active_count += 1;
                                bg_maintenance_active_count += 1;
                            }
                        }
                    }
                }
                let at_worker_cap = worker_active_count >= effective_max;
                if st.queue.is_empty() {
                    (None, Vec::new(), Vec::new(), backoff_wakes)
                } else {
                    let mut failed_dep_blocks: Vec<(
                        String,
                        Vec<String>,
                        bool,
                        String,
                    )> = Vec::new();
                    let mut preempt_bg_ids: Vec<String> = Vec::new();
                    let mut scored_candidates: Vec<(usize, usize)> = Vec::new();
                    for (idx, tid) in st.queue.iter().enumerate() {
                        if dependency_write_failures.contains(tid)
                            || st.done_notifies.contains_key(tid)
                            || st.active.contains(tid)
                        {
                            continue;
                        }
                        if let Some(&(_, until)) = st.task_error_backoff.get(tid) {
                            if until > now_inst {
                                let remaining = until.duration_since(now_inst);
                                if !st.backoff_wake_scheduled.contains(tid) {
                                    backoff_wakes.push((tid.clone(), remaining));
                                }
                                continue;
                            }
                        }
                        let Some(snap) = st.tasks.get(tid) else {
                            continue;
                        };
                        let eff_holder = ha_operators::fsm::effective_runtime_slot(snap);
                        let eff_policy = ha_operators::fsm::lookup_role_policy_for_key(
                            eff_holder,
                            snap.policy_subagent_role(),
                            snap.is_design_member(),
                        );
                        let is_control_plane = eff_policy.is_control_plane_slot;
                        let is_direct_user_input = snap.last_input_is_human_origin;
                        let is_paused = ha_operators::fsm::queue_admission_op::evaluate_queue_pause(
                            ha_operators::fsm::queue_admission_op::QueuePauseFacts {
                                task_inference_paused: Self::is_task_inference_paused_in_state(&st, snap),
                                startup_gate_paused,
                                is_control_plane,
                                is_direct_user_input,
                            },
                        );
                        let mut failed_deps: Vec<String> = Vec::new();
                        let mut has_dead_producer_dep = false;
                        let mut recovery_owner: Option<String> = None;
                        let mut dependency_waiting = false;
                        for dep_id in &snap.depends_on {
                            let req = snap
                                .dependency_requirements
                                .get(dep_id)
                                .copied()
                                .unwrap_or_default();
                            let dep_opt = st.tasks.get(dep_id);
                            let plan = ha_operators::dag_sched_op::evaluate_dependency_wait_edge_in_scope(
                                dep_opt.map(|v| v.as_ref()),
                                req,
                                &st.tasks,
                            );
                            match plan {
                                Ok(edge_plan) => match edge_plan.readiness {
                                    ha_operators::dag_sched_op::DependencyReadiness::Satisfied => {}
                                    ha_operators::dag_sched_op::DependencyReadiness::Waiting => {
                                        dependency_waiting = true;
                                    }
                                    ha_operators::dag_sched_op::DependencyReadiness::Failed => {
                                        failed_deps.push(dep_id.clone());
                                        if edge_plan.wait_reason
                                            == ha_operators::dag_sched_op::DependencyWaitReason::UpstreamTerminalWithoutProducer
                                        {
                                            has_dead_producer_dep = true;
                                        }
                                        if recovery_owner.is_none() {
                                            if let Ok((_, owner_key)) =
                                                ha_operators::dag_sched_op::resolve_dependency_recovery_owner(
                                                    dep_opt.map(|v| v.as_ref()),
                                                    snap,
                                                )
                                            {
                                                recovery_owner = Some(owner_key);
                                            }
                                        }
                                    }
                                },
                                Err(_) => {
                                    failed_deps.push(dep_id.clone());
                                }
                            }
                        }
                        let allows_concurrent = eff_policy.allows_concurrent_runtime;
                        let eff_session_slot =
                            ha_types::task_projection_core::effective_runtime_session_slot(snap);
                        let mut active_bg_for_holder: Vec<String> = Vec::new();
                        let mut has_active_human = false;
                        if !allows_concurrent {
                            for aid in &st.active {
                                if let Some(at) = st.tasks.get(aid) {
                                    let genuinely_running =
                                        ha_operators::task_ops::is_task_active_or_scheduled(at);
                                    if genuinely_running
                                        && ha_types::task_projection_core::effective_runtime_session_slot(at)
                                            == eff_session_slot
                                    {
                                        if at.last_input_is_human_origin {
                                            has_active_human = true;
                                        } else {
                                            active_bg_for_holder.push(aid.clone());
                                        }
                                    }
                                }
                            }
                        }
                        let control_plane_action = if !allows_concurrent {
                            ha_operators::fsm::evaluate_control_plane_preemption(
                                ha_operators::fsm::ControlPlanePreemptionFacts {
                                    is_control_plane,
                                    incoming_is_human_origin: is_direct_user_input,
                                    has_active_human_turn: has_active_human,
                                    has_active_background_turn: !active_bg_for_holder.is_empty(),
                                },
                            )
                        } else {
                            ha_operators::fsm::ControlPlanePreemptionAction::AdmitImmediately
                        };
                        let cand_proj = ha_types::canonical_project_id(
                            snap.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        );
                        let proj_cfg = self.resolve_project_concurrency_in_state(
                            &cfg,
                            snap.project_id.as_deref(),
                        );
                        let proj_cap = proj_cfg.max_concurrency.max(1);
                        let is_global_control_plane = is_control_plane
                            && ha_types::is_global_project(cand_proj);
                        let is_bg_maintenance = ha_operators::fsm::classify_scheduler_slot(
                            is_control_plane,
                            eff_policy.base_role,
                            snap.is_memory_background(),
                        ) == ha_operators::fsm::SchedulerSlotClass::BackgroundMaintenance;
                        let is_urgent_p0 = is_bg_maintenance
                            && (snap.title.contains("P0") || snap.title.contains("· P0"));
                        let allowed_bg_slots = if is_bg_maintenance {
                            ha_operators::fsm::evaluate_background_maintenance_cap(
                                fg_worker_active_count,
                                effective_max,
                                is_urgent_p0,
                            )
                        } else {
                            usize::MAX
                        };
                        let admission = ha_operators::fsm::evaluate_queue_admission(
                            ha_operators::fsm::QueueAdmissionFacts {
                                paused: is_paused,
                                dependency_failed: !failed_deps.is_empty(),
                                dependency_waiting,
                                worker_cap_reached: !is_control_plane && at_worker_cap,
                                background_maintenance_cap_reached: is_bg_maintenance
                                    && bg_maintenance_active_count >= allowed_bg_slots,
                                // Per-project online cap counts interactive + lead + worker total online.
                                // Existing active tasks are never killed; only new queued tasks wait.
                                project_cap_reached: !is_bg_maintenance
                                    && !is_global_control_plane
                                    && active_online_by_proj
                                        .get(cand_proj)
                                        .copied()
                                        .unwrap_or(0)
                                        >= proj_cap,
                                implicit_session_cap_reached: !is_control_plane
                                    && eff_policy.profile == ha_operators::fsm::RoleProfileId::Implicit
                                    && active_top_implicit_by_proj
                                        .get(cand_proj)
                                        .copied()
                                        .unwrap_or(0)
                                        >= self
                                            .bedrock_tunables()
                                            .turn_loop
                                            .max_live_implicit_sessions_per_project,
                                memory_audit_cap_reached:
                                    ha_operators::fsm::evaluate_memory_audit_cap(
                                        snap.is_memory_background(),
                                        active_memory_audit_count,
                                        ha_operators::fsm::DEFAULT_MEMORY_AUDIT_MAX_CONCURRENCY,
                                    ),
                                serialized_slot_wait: matches!(
                                    control_plane_action,
                                    ha_operators::fsm::ControlPlanePreemptionAction::SerializeWait
                                ),
                                preempt_active_background: matches!(
                                    control_plane_action,
                                    ha_operators::fsm::ControlPlanePreemptionAction::PreemptActiveBackground
                                ),
                            },
                        );
                        match admission {
                            ha_operators::fsm::QueueAdmissionDecision::Wait => continue,
                            ha_operators::fsm::QueueAdmissionDecision::FailDependency => {
                                let owner = recovery_owner.unwrap_or_else(|| {
                                    snap.current_owner
                                        .clone()
                                        .or_else(|| snap.agent_key.clone())
                                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
                                });
                                failed_dep_blocks.push((
                                    tid.clone(),
                                    failed_deps,
                                    has_dead_producer_dep,
                                    owner,
                                ));
                                continue;
                            }
                            ha_operators::fsm::QueueAdmissionDecision::PreemptBackground => {
                                for bid in active_bg_for_holder {
                                    if !preempt_bg_ids.contains(&bid) {
                                        preempt_bg_ids.push(bid);
                                    }
                                }
                                continue;
                            }
                            ha_operators::fsm::QueueAdmissionDecision::Run => {}
                        }
                        let priority_rule = appsdk_table_engine::find_rule(ha_operators::fsm::EXPLICIT_PRIORITY_TABLE,
                            |rule| {
                                rule.is_control_plane == is_control_plane
                                    && (!rule.is_control_plane
                                        || rule.is_direct_user_input == is_direct_user_input)
                            },
                        )
                        .expect("explicit queue priority table must have unique matching rows")
                        .expect("explicit queue priority table must classify each candidate");
                        let score = ha_operators::dag_sched_op::bottleneck_score(tid, &st.tasks)
                            .saturating_add(priority_rule.priority_bonus);
                        scored_candidates.push((idx, score));
                    }
                    let best = scored_candidates
                        .into_iter()
                        .reduce(ha_operators::fsm::queue_admission_op::choose_queue_candidate);
                    let mut preempt_txs = Vec::new();
                    for bid in preempt_bg_ids {
                        st.pending_requeue.insert(bid.clone());
                        if let Some(tx) = st.abort_txs.get(&bid).cloned() {
                            preempt_txs.push(tx);
                        }
                    }
                    let picked = if failed_dep_blocks.is_empty() { best } else { None }.and_then(|(i, _)| {
                        let tid = st.queue.remove(i)?;
                        let epoch = st.tasks.get(&tid)?.owner_epoch;
                        let (abort_tx, abort_rx) = watch::channel(false);
                        let done_notify = Arc::new(Notify::new());
                        st.active.insert(tid.clone());
                        st.active_started_at
                            .insert(tid.clone(), chrono::Utc::now());
                        st.abort_txs.insert(tid.clone(), abort_tx);
                        st.done_notifies.insert(tid.clone(), Arc::clone(&done_notify));
                        if let Some(ak) = st.tasks.get(&tid).and_then(|t| t.agent_key.clone()) {
                            Self::mark_agent_busy_in_state(&mut st, &ak);
                        }
                        Some((tid, epoch, abort_rx, done_notify))
                    });
                    backoff_wakes.retain(|(wtid, _)| st.backoff_wake_scheduled.insert(wtid.clone()));
                    (picked, failed_dep_blocks, preempt_txs, backoff_wakes)
                }
            };
            if !backoff_wakes.is_empty() {
                if let Some(handle) = self.inference_runtime_handle() {
                    for (wtid, delay) in backoff_wakes {
                        let rt = Arc::clone(self);
                        handle.spawn(async move {
                            tokio::time::sleep(delay).await;
                            rt.write_scheduler().backoff_wake_scheduled.remove(&wtid);
                            rt.drain_queue();
                        });
                    }
                } else {
                    let mut st = self.write_scheduler();
                    for (wtid, _) in backoff_wakes {
                        st.backoff_wake_scheduled.remove(&wtid);
                    }
                }
            }
            for tx in preempt_txs {
                if let Err(_closed) = tx.send(true) {}
            }
            let had_failed_dependency_blocks = !failed_dep_blocks.is_empty();
            for (blocked_tid, failed_deps, has_dead_producer_dep, recovery_owner) in failed_dep_blocks {
                // Passive Framework Invariant: an upstream dependency failure (or terminal upstream
                // with no future producer) is a real failure, NOT a synthetic human approval.
                let (code, reason) =
                    ha_operators::fsm::queue_admission_op::format_dependency_failure(
                        has_dead_producer_dep,
                        &failed_deps,
                        &recovery_owner,
                    );
                let mut fm = BTreeMap::new();
                fm.insert("code".into(), Value::String(code.into()));
                fm.insert("message".into(), Value::String(reason.clone()));
                fm.insert("retryable".into(), Value::Bool(false));
                fm.insert(
                    "recoveryOwner".into(),
                    Value::String(recovery_owner.clone()),
                );
                let fail_entry = match self.store.append(
                    &self.store.journal_path(&blocked_tid),
                    "task.failed",
                    fm,
                ) {
                    Ok(entry) => entry,
                    Err(error) => {
                        eprintln!(
                            "ERROR: could not persist upstream dependency failure for task {blocked_tid}; task remains queued for recovery: {error}"
                        );
                        dependency_write_failures.insert(blocked_tid.clone());
                        self.broadcast_update(
                            "task.updated",
                            json!({
                                "taskId": blocked_tid,
                                "dependencyFailurePersistenceError": error.to_string(),
                            }),
                        );
                        continue;
                    }
                };
                let failure_event_id = Some(format!("{blocked_tid}:task.failed:{}", fail_entry.seq));
                let mut rebuilt_failed: Option<TaskSnapshot> = None;
                {
                    let mut st = self.write_scheduler();
                    st.queue.retain(|id| id != &blocked_tid);
                    st.pending_requeue.remove(&blocked_tid);
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(&blocked_tid) {
                        rebuilt_failed = Some(rebuilt.clone());
                        st.tasks.insert(blocked_tid.clone(), Arc::new(rebuilt));
                    }
                }
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "taskId": blocked_tid,
                        "status": "failed",
                        "reason": code,
                        "recoveryOwner": recovery_owner,
                    }),
                );
                self.notify_dag_reevaluation(&blocked_tid, "upstream_dep_failed");
                if let Some(failed_snap) = rebuilt_failed {
                    self.dispatch_table_driven_outcome_notification(&failed_snap);
                    if failed_snap
                        .parent_task_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .is_none()
                    {
                        let notice = format!(
                            "[死上游依赖失败 · 需恢复处理] 下游任务「{}」（{}）因前置依赖（{}）已终结且无法继续推进，已显式标为失败。\n详情：{reason}",
                            failed_snap.title,
                            blocked_tid,
                            failed_deps.join(", ")
                        );
                        if matches!(
                            ha_types::ConsoleAgentRole::from_agent_key(&recovery_owner),
                            ha_types::ConsoleAgentRole::Explicit
                                | ha_types::ConsoleAgentRole::Ceo
                        ) {
                            if failed_snap.creator_id.as_deref().map(str::trim)
                                != Some(recovery_owner.as_str())
                            {
                                let _ignored = self.wake_idle_ticket_holder_for_delivery_ex_preferred(
                                    &recovery_owner,
                                    failed_snap.project_id.as_deref(),
                                    code,
                                    &notice,
                                    failure_event_id.as_deref(),
                                    false,
                                    failed_snap.origin_task_id.as_deref(),
                                );
                            }
                        } else {
                            let target_proj = failed_snap
                                .project_id
                                .as_deref()
                                .map(ha_types::canonical_project_id);
                            let mgr_tid = {
                                let st = self.read_scheduler();
                                let from_dep_parent = failed_deps.iter().find_map(|dep_id| {
                                    st.tasks
                                        .get(dep_id)
                                        .and_then(|dep| dep.parent_task_id.as_deref())
                                        .and_then(|pid| st.tasks.get(pid))
                                        .filter(|p| {
                                            !p.archived
                                                && p.stage != Some(TaskStage::Closed)
                                                && (p.agent_key.as_deref()
                                                    == Some(recovery_owner.as_str())
                                                    || p.current_owner.as_deref()
                                                        == Some(recovery_owner.as_str()))
                                        })
                                        .map(|p| p.task_id.clone())
                                });
                                from_dep_parent.or_else(|| {
                                    st.tasks
                                        .values()
                                        .filter(|t| {
                                            !t.archived
                                                && t.task_id != blocked_tid
                                                && t.stage != Some(TaskStage::Closed)
                                                && t.parent_task_id.is_none()
                                                && t.subagent_role.is_none()
                                                && t.project_id
                                                    .as_deref()
                                                    .map(ha_types::canonical_project_id)
                                                    == target_proj
                                                && (t.agent_key.as_deref()
                                                    == Some(recovery_owner.as_str())
                                                    || t.current_owner.as_deref()
                                                        == Some(recovery_owner.as_str()))
                                        })
                                        .max_by(|a, b| {
                                            a.updated_at
                                                .cmp(&b.updated_at)
                                                .then_with(|| a.task_id.cmp(&b.task_id))
                                        })
                                        .map(|t| t.task_id.clone())
                                })
                            };
                            if let Some(ref tid) = mgr_tid {
                                let progress = format!(
                                    "下游任务 {blocked_tid} 因死上游失败，等待恢复处理"
                                );
                                if let Err(err) = self.wake_task_with_correlated_input(
                                    tid,
                                    &notice,
                                    code,
                                    Some(&progress),
                                    "framework_watchdog",
                                    failure_event_id.as_deref(),
                                ) {
                                    eprintln!(
                                        "[ha-runtime][task_lifecycle] wake_task_with_correlated_input for {tid} failed: {err}"
                                    );
                                }
                            } else {
                                let _ignored = self.wake_idle_ticket_holder_for_delivery_ex_preferred(
                                    &recovery_owner,
                                    failed_snap.project_id.as_deref(),
                                    code,
                                    &notice,
                                    failure_event_id.as_deref(),
                                    false,
                                    failed_snap.origin_task_id.as_deref(),
                                );
                            }
                        }
                    }
                }
            }
            if had_failed_dependency_blocks {
                // Retry the queue scan after persisting or deferring dependency failures.
                // Failed writes are skipped for this drain call so independent ready work advances.
                continue;
            }
            let Some((tid, epoch, abort_rx, done_notify)) = picked_with_abort else { break };
            let Some(handle) = self.inference_runtime_handle() else {
                let mut st = self.write_scheduler();
                st.active.remove(&tid);
                st.abort_txs.remove(&tid);
                st.done_notifies.remove(&tid);
                st.queue.push_front(tid);
                break;
            };
            let rt = Arc::clone(self);
            let guard = ActiveTaskGuard {
                rt: Arc::clone(&rt),
                task_id: tid.clone(),
                done: done_notify,
            };
            handle.spawn(async move {
                rt.run_task_with_abort(&tid, epoch, abort_rx).await;
                drop(guard);
                rt.notify_dag_reevaluation(&tid, "task_completed");
                rt.drain_queue();
            });
        }
    }
}

impl KernelRuntime {
    /// Deterministic event-driven continuation when a task enters/wakes in
    /// `ReadyForReview` with no open parent task. This replaces background
    /// watchdog heuristics: the route is computed once from durable state and
    /// delivered with a stable delivery event id (idempotent retries).
    pub(crate) fn ensure_ready_for_review_continuation(self: &Arc<Self>, snap: &TaskSnapshot) {
        if snap.archived
            || snap.is_design_member()
            || snap.stage == Some(TaskStage::Closed)
            || snap.status != TaskStatus::ReadyForReview
        {
            return;
        }
        if self.has_live_children(&snap.task_id) {
            return;
        }
        let parent_open = snap
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|pid| !pid.is_empty())
            .map(|pid| {
                self.read_scheduler()
                    .tasks
                    .get(pid)
                    .cloned()
                    .or_else(|| self.store.rebuild_task_snapshot(pid).map(Arc::new))
            })
            .flatten()
            .is_some_and(|parent| {
                !parent.archived
                    && parent.stage != Some(TaskStage::Closed)
                    && !parent.status.is_terminal()
            });
        // A live parent is already woken by the delegated outcome notification
        // table; only top-level / orphaned ReadyForReview needs explicit routing.
        if parent_open {
            return;
        }
        let raw_owner = snap
            .current_owner
            .as_deref()
            .or(snap.agent_key.as_deref())
            .map(str::trim)
            .unwrap_or("");
        let target_owner = if ha_types::is_user_facing_agent_key(raw_owner) {
            raw_owner.to_string()
        } else {
            let hub = self.resolve_registered_explicit_hub(snap);
            if hub.trim().is_empty() {
                ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
            } else {
                hub
            }
        };
        if target_owner.trim().is_empty() {
            return;
        }
        let event_id = format!("rfr:{}:{}", snap.task_id, snap.owner_epoch);
        let summary = snap
            .checkpoint
            .as_ref()
            .map(|c| c.summary.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("子执行已交回结果");
        let notice = format!(
            "[待验收回执 · 请立即核查并收口]\n任务「{}」（{}）已处于 ReadyForReview，父任务不存在或已终结，当前责任人：{}。\n最新交回摘要：{}\n\n请立即处理：\n1. 核查交付证据后调用 task.close(taskId=\"{}\", outcome=\"succeeded|failed\", summary=\"...\") 正式关闭；\n2. 若需继续返工，调用 task.resume 打回或重新派发执行任务；\n3. 若确需人类裁决，调用 ask.user(question=\"...\", options=[...])。",
            snap.title, snap.task_id, raw_owner, summary, snap.task_id
        );
        let delivered = self.wake_idle_ticket_holder_for_delivery_ex_preferred(
            &target_owner,
            snap.project_id.as_deref(),
            "ready_for_review_handoff",
            &notice,
            Some(&event_id),
            false,
            snap.origin_task_id.as_deref(),
        );
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": snap.task_id,
                "readyForReviewContinuation": delivered,
                "readyForReviewTarget": target_owner,
            }),
        );
    }
}





mod s4_execution_impl {
//! S4 Execution runtime Subject (`S4_EXECUTION`, layer `L2Execution`).
//!
//! Orchestrates pure `ha_operators::subjects::s4_execution` chips (`S4_TASK_CREATE_ADMISSION`,
//! `S4_TASK_WAKEUP`, `S4_TASK_MUTATION`) and delegates all Task journal/state writes to
//! single-owner `task_lifecycle` helpers without bypassing storage invariants.

use crate::{CreateTrustLevel, KernelRuntime, ProjectedTask};
use ha_operators::fsm::lookup_role_policy_for_key;
use crate::review_gate::{probe_review_report_file, validate_review_report_file};
use ha_operators::review_op::{
    engineering_failure_kind_to_review_acceptance, evaluate_review_receipt_gate_scope,
    has_valid_review_escalation_recipient, review_report_file_fact_to_close_turn,
    summarize_valid_review_round, AcceptanceConsumer, EngineeringDeliveryAcceptanceVerdict,
    ReviewReceiptGateScope, ReviewReceiptGateScopeFacts,
};
use ha_operators::subjects::s4_execution::{
    s4_dead_upstream_audit_dispatch, s4_dead_upstream_cleanup_handoff, s4_task_close_turn,
    s4_task_create_admission, s4_task_mutation, BoundTicketFacts,
    TaskCreateAdmissionRequest, TaskMutationContext, TaskMutationRequest,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    AdmittedCloseTurn, AdmittedDeadUpstreamAuditDispatch, AdmittedDeadUpstreamCleanupHandoff,
    AdmittedTaskCreate, CloseTurnContext, CloseTurnDelegatedChildrenFact, CloseTurnDeliveryFacts,
    CloseTurnMode, CloseTurnReportFileFact, CloseTurnRequest, CloseTurnRequestBody, CloseTurnReviewReportEvent,
    ConsoleAgentRole, DeadUpstreamAuditDispatchContext, DeadUpstreamAuditDispatchRequest,
    DeadUpstreamCleanupHandoffContext, DeadUpstreamCleanupHandoffRequest, DeliveryOutcome,
    KernelError, SubagentRole, TaskCreateTrust, TaskMutationMode,
    TaskSnapshot, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Pure admission step for `S4_TASK_CREATE_ADMISSION` without persisting yet.
///
/// Used by `dispatch/task/create.rs` before minting a cross-project ticket so wait-graph
/// cycle detection and trust/lineage checks execute ONCE via S4 before any ticket side effect.
pub fn admit_task_create_via_chip(
    rt: &Arc<KernelRuntime>,
    input: &TaskCreateInput,
    auto_dispatch: bool,
    trust: CreateTrustLevel,
    pending_cross_ticket: bool,
) -> Result<AdmittedTaskCreate, KernelError> {
    let trust_port = match trust {
        CreateTrustLevel::External => TaskCreateTrust::External,
        CreateTrustLevel::Internal => TaskCreateTrust::Internal,
    };

    let reviewer_parent_snapshot = if input.subagent_role == Some(SubagentRole::Reviewer) {
        input
            .parent_task_id
            .as_deref()
            .and_then(|pid| rt.store.rebuild_task_snapshot(pid))
    } else {
        None
    };

    let bound_ticket = input
        .ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| rt.get_structured_ticket(tid))
        .map(|t| BoundTicketFacts {
            ticket_id: t.ticket_id,
            project_id: t.project_id,
            kind: t.kind,
            status: t.status,
            has_bugs: !t.bug_ids.is_empty(),
        });

    let fallback_task_id = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let mut normalized_input = input.clone();
    if let Some(target_ak) = crate::session_task_tags::input_interactive_root_agent(input) {
        let active_sid = rt.resolve_external_ingress_session_id(target_ak);
        crate::session_task_tags::normalize_interactive_root_session_input(
            &mut normalized_input,
            &active_sid,
        );
    }
    let req = TaskCreateAdmissionRequest {
        input: Box::new(normalized_input),
        trust: trust_port,
        auto_dispatch,
        pending_cross_ticket,
        fallback_task_id,
        reviewer_parent_snapshot: reviewer_parent_snapshot.map(Box::new),
        bound_ticket: bound_ticket.map(Box::new),
    };

    let st = rt.read_scheduler();
    s4_task_create_admission()
        .run(&st.tasks, req)
        .map_err(KernelError::Invalid)?
}

/// Authoritative S4 runtime Task creation entrypoint backed by `S4_TASK_CREATE_ADMISSION`.
pub fn create_task_via_chip(
    rt: &Arc<KernelRuntime>,
    mut input: TaskCreateInput,
    auto_dispatch: bool,
    trust: CreateTrustLevel,
) -> Result<ProjectedTask, KernelError> {
    if let Some(target_ak) = crate::session_task_tags::input_interactive_root_agent(&input) {
        let active_sid = rt.resolve_external_ingress_session_id(target_ak);
        crate::session_task_tags::normalize_interactive_root_session_input(&mut input, &active_sid);
    }
    let admitted = admit_task_create_via_chip(rt, &input, auto_dispatch, trust, false)?;
    rt.persist_admitted_task_create(input, &admitted)
}

/// Authoritative S4 runtime Task mutation (`task.update`) entrypoint backed by `S4_TASK_MUTATION`.
#[derive(Debug, Clone, Default)]
pub struct TaskMutateChipPatch<'a> {
    pub title: Option<&'a str>,
    pub progress_note: Option<&'a str>,
    pub directive: Option<&'a str>,
    pub stage: Option<&'a str>,
    pub delivery_mode: Option<&'a str>,
}

pub async fn mutate_task_via_chip(
    rt: &Arc<KernelRuntime>,
    (target_task_id, caller_task_id, caller_agent_key): (&str, &str, &str),
    patch: TaskMutateChipPatch<'_>,
) -> Result<Value, String> {
    let TaskMutateChipPatch {
        title,
        progress_note,
        directive,
        stage,
        delivery_mode,
    } = patch;
    let target_snapshot = rt.get_task(target_task_id).map(|p| p.snapshot);
    let origin_anchor = target_snapshot.as_ref().and_then(|task| {
        if task.subagent_role.is_some() {
            rt.origin_reference(target_task_id)
        } else {
            rt.resolve_origin_anchor_for_task(target_task_id)
        }
    });
    let existing_queued_followup_id = target_snapshot.as_ref().and_then(|snap| {
        let st = rt.read_scheduler();
        st.tasks.values().find_map(|t| {
            (!t.archived
                && t.stage != Some(TaskStage::Closed)
                && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                && t.parent_task_id == snap.parent_task_id
                && t.depends_on.iter().any(|d| d == target_task_id)
                && t.write_scope == snap.write_scope)
                .then(|| t.task_id.clone())
        })
    });

    let ctx = TaskMutationContext {
        target_snapshot: target_snapshot.as_ref(),
        target_task_id,
        caller_task_id,
        caller_agent_key,
        origin_anchor: origin_anchor.as_deref(),
        existing_queued_followup_id: existing_queued_followup_id.as_deref(),
        delivery_mode,
    };
    let admitted = s4_task_mutation().run(
        &ctx,
        TaskMutationRequest {
            title,
            progress_note,
            directive,
            stage,
        },
    )?;

    let admitted_parts = admitted.into_parts();
    let task_ref = &admitted_parts.task;
    match admitted_parts.mode {
        TaskMutationMode::QueueFollowup => {
            let dir_text = admitted_parts
                .aligned_directive
                .as_deref()
                .ok_or_else(|| "missing aligned directive for queue followup".to_string())?;
            let follow_title = admitted_parts
                .followup_title
                .as_deref()
                .ok_or_else(|| "missing followup title".to_string())?
                .to_string();
            if let Some(ref dup_id) = admitted_parts.dedupe_followup_task_id {
                let mut um = BTreeMap::new();
                um.insert("updatedBy".into(), Value::String(caller_agent_key.to_string()));
                um.insert("title".into(), Value::String(follow_title));
                um.insert("directive".into(), Value::String(dir_text.to_string()));
                rt.persist_task_update_with_broadcast(
                    dup_id,
                    um,
                    json!({ "taskId": dup_id, "dedupedQueuedFollowup": true }),
                )
                .map_err(|e| e.to_string())?;
                return Ok(json!({
                    "updated": true,
                    "deduped": true,
                    "deliveryMode": "queue",
                    "queuedAfterTaskId": task_ref,
                    "taskId": dup_id,
                    "editableInQueue": true,
                }));
            }
            let snap = target_snapshot.expect("target snapshot validated by S4_TASK_MUTATION");
            let created = rt
                .create_task(
                    TaskCreateInput {
                        title: follow_title,
                        directive: dir_text.to_string(),
                        project_id: snap.project_id,
                        parent_task_id: snap.parent_task_id,
                        ticket_id: snap.ticket_id,
                        creator_id: Some(caller_agent_key.to_string()),
                        initial_owner: snap.agent_key.clone(),
                        agent_key: snap.agent_key,
                        workspace_cwd: snap.workspace_cwd,
                        subagent_role: snap.subagent_role,
                        task_kind: snap.task_kind,
                        depends_on: vec![task_ref.to_string()],
                        write_scope: snap.write_scope,
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "deliveryMode": "queue",
                "queuedAfterTaskId": task_ref,
                "taskId": created.snapshot.task_id,
                "editableInQueue": true,
            }))
        }
        TaskMutationMode::SteerActive => {
            let dir_text = admitted_parts
                .aligned_directive
                .as_deref()
                .ok_or_else(|| "missing aligned directive for steer".to_string())?;
            let steered = rt
                .steer_task(task_ref.as_str(), dir_text, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "steered": true,
                "deliveryMode": "steer",
                "taskId": task_ref,
                "task": steered,
            }))
        }
        TaskMutationMode::PatchInPlace => {
            if admitted_parts.unarchive_before_patch {
                rt.set_task_archived(task_ref.as_str(), false)
                    .map_err(|e| e.to_string())?;
            }
            if admitted_parts.reopen_before_patch {
                rt.reopen_task_by_actor(task_ref.as_str(), caller_agent_key)
                    .map_err(|e| e.to_string())?;
            }
            let mut upd = BTreeMap::new();
            if let Some(t) = admitted_parts.title {
                upd.insert("title".into(), Value::String(t));
            }
            if let Some(n) = admitted_parts.progress_note {
                upd.insert("progressNote".into(), Value::String(n));
            }
            if let Some(d) = admitted_parts.aligned_directive {
                upd.insert("directive".into(), Value::String(d));
            }
            if let Some(s) = admitted_parts.patch_stage {
                upd.insert("stage".into(), Value::String(s));
            }
            rt.persist_task_update(task_ref.as_str(), upd)
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "editedInQueue": admitted_parts.edited_in_queue,
                "taskId": task_ref,
            }))
        }
    }
}

fn collect_close_turn_delivery_facts(
    rt: &KernelRuntime,
    target_snap: &TaskSnapshot,
    pending_edits: bool,
) -> Result<CloseTurnDeliveryFacts, String> {
    let tid = target_snap.task_id.as_str();
    let ticket_idx = rt.load_ticket_ledger_index();
    let (
        requires_engineering_review,
        review_tier,
        ticket_kind,
        has_code_or_file_changes,
        has_live_children_or_delegations,
        latest_receipt,
        delegated_children,
    ) = {
        let st = rt.read_scheduler();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for c in st.tasks.values() {
            if let Some(pid) = c.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(c);
            }
        }
        let direct_kids = children_by_parent.get(tid).map(Vec::as_slice).unwrap_or(&[]);
        let requires_plan_and_review = KernelRuntime::requires_review_for_children(
            target_snap,
            pending_edits,
            direct_kids.iter().copied(),
        )?;

        let mut has_live_kids = false;
        let mut any_child_file_changes = false;
        let mut direct_eng_children: Vec<(&TaskSnapshot, Option<DeliveryOutcome>)> = Vec::new();
        for &c in direct_kids {
            if c.archived {
                continue;
            }
            let eff = KernelRuntime::effective_task_status_in_state(&st, c);
            if c.stage != Some(TaskStage::Closed)
                && eff.is_in_flight()
                && eff != TaskStatus::ReadyForReview
            {
                has_live_kids = true;
            }
            let c_fc = KernelRuntime::snapshot_has_file_changes(c);
            if c_fc {
                any_child_file_changes = true;
            }
            if c.subagent_role.is_none()
                && (c.task_kind.is_some_and(|k| k.requires_plan_and_review()) || c_fc)
            {
                direct_eng_children.push((c, c.delivery_outcome));
            }
        }
        let parent_is_implicit = target_snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| st.tasks.get(pid))
            .and_then(|p| p.agent_key.as_deref())
            .is_some_and(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit);
        let has_live_outgoing_tickets =
            KernelRuntime::has_live_outgoing_tickets_in_state(&st, &ticket_idx, tid);
        let has_live_children_or_delegations = has_live_kids || has_live_outgoing_tickets;

        let scope = evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
            requires_plan_and_review,
            is_leaf_subagent: target_snap.subagent_role.is_some(),
            parent_is_implicit_orchestrator: parent_is_implicit,
        })?;

        let delegated_children = if scope != ReviewReceiptGateScope::Exempt
            && !has_live_children_or_delegations
            && !pending_edits
            && !ha_operators::subjects::s5_terminal_review_plan::has_own_edits_pure(target_snap)
            && target_snap.review_receipts.is_empty()
            && !direct_eng_children.is_empty()
        {
            let mut last_verified = None;
            let mut failed = None;
            for (child_snap, child_delivery_outcome) in &direct_eng_children {
                match rt.evaluate_snapshot_delivery_indexed(
                    (&st, &children_by_parent, &ticket_idx),
                    child_snap,
                    AcceptanceConsumer::TaskCloseSucceeded,
                    *child_delivery_outcome,
                    false,
                ) {
                    EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } => {
                        if verified_receipt.is_some() {
                            last_verified = verified_receipt;
                        }
                    }
                    EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason } => {
                        failed = Some((engineering_failure_kind_to_review_acceptance(kind), reason));
                        break;
                    }
                }
            }
            match failed {
                Some((kind, reason)) => CloseTurnDelegatedChildrenFact::Failed { kind, reason },
                None => CloseTurnDelegatedChildrenFact::AllPassed {
                    verified_receipt: last_verified,
                },
            }
        } else {
            CloseTurnDelegatedChildrenFact::NotApplicable
        };

        let ticket_kind = target_snap
            .ticket_id
            .as_deref()
            .and_then(|tid_ref| ticket_idx.get(tid_ref))
            .map(|t| t.kind.clone());
        let has_code_or_file_changes =
            pending_edits || KernelRuntime::snapshot_has_file_changes(target_snap) || any_child_file_changes;
        let latest_receipt = target_snap
            .review_receipts
            .last()
            .filter(|_| !pending_edits)
            .cloned();

        let review_tier = if pending_edits {
            ha_operators::review_op::ReviewTier::L1ConsolidatedRoot
        } else {
            rt.compute_task_review_tier_in_state(&children_by_parent, target_snap)
        };

        (
            scope != ReviewReceiptGateScope::Exempt,
            review_tier,
            ticket_kind,
            has_code_or_file_changes,
            has_live_children_or_delegations,
            latest_receipt,
            delegated_children,
        )
    };

    let latest_receipt_report_fact = match latest_receipt.as_ref() {
        Some(r) => review_report_file_fact_to_close_turn(probe_review_report_file(r.report_path.as_deref())),
        None => CloseTurnReportFileFact::MissingPath,
    };

    Ok(CloseTurnDeliveryFacts {
        requires_engineering_review,
        review_tier,
        ticket_kind,
        has_code_or_file_changes,
        has_live_children_or_delegations,
        latest_receipt,
        latest_receipt_report_fact,
        delegated_children,
    })
}

fn collect_unsettled_inbound_ticket_id(
    rt: &KernelRuntime,
    target_snap: &TaskSnapshot,
    closing_self: bool,
    is_shared_main_session: bool,
) -> Option<String> {
    if !(closing_self && is_shared_main_session) {
        return None;
    }
    let tid = target_snap.task_id.as_str();
    target_snap
        .ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|btid| rt.get_structured_ticket(btid))
        .filter(|t| {
            !t.status.is_terminal()
                && t.linked_task_id
                    .as_deref()
                    .map(|s| s.trim().is_empty() || s.trim() == tid)
                    .unwrap_or(true)
        })
        .map(|t| t.ticket_id)
}

/// Authoritative S4 runtime close-admission entrypoint backed by `S4_TASK_CLOSE_TURN`
/// (`AdmitClose` mode), used by `admit_task_close`, `close_turn_at_epoch`, and `backend_dispatch`.
pub fn admit_task_close_via_chip(
    rt: &KernelRuntime,
    target_snap: &TaskSnapshot,
    closing_self: bool,
    outcome: &str,
    delivery: Option<DeliveryOutcome>,
    pending_edits: bool,
) -> Result<AdmittedCloseTurn, KernelError> {
    let tid = target_snap.task_id.as_str();
    let is_shared_main_session = KernelRuntime::is_shared_main_session_task(target_snap);
    let unsettled_inbound_ticket_id =
        collect_unsettled_inbound_ticket_id(rt, target_snap, closing_self, is_shared_main_session);
    let (live_child_ids, live_outgoing_ticket_ids, delivery_facts, delivery_facts_error) = {
        let kids = rt.live_child_ids(tid);
        if outcome == "succeeded" {
            let tkts = rt.live_outgoing_ticket_ids(tid);
            let (facts, ferr) = if kids.is_empty() && tkts.is_empty() {
                match collect_close_turn_delivery_facts(rt, target_snap, pending_edits) {
                    Ok(f) => (Some(f), None),
                    Err(e) => (None, Some(e)),
                }
            } else {
                (None, None)
            };
            (kids, tkts, facts, ferr)
        } else {
            (kids, Vec::new(), None, None)
        }
    };

    let ctx = CloseTurnContext {
        target_task: Some(target_snap.clone()),
        live_child_ids,
        live_outgoing_ticket_ids,
        is_shared_main_session,
        unsettled_inbound_ticket_id,
        delivery_facts,
        delivery_facts_error,
        ..Default::default()
    };
    let req = CloseTurnRequest::new(CloseTurnRequestBody {
        mode: CloseTurnMode::AdmitClose,
        target_task_id: tid,
        caller_task_id: if closing_self { tid } else { "" },
        holder: "",
        outcome,
        raw_summary: None,
        user_reply: None,
        raw_stop_reason: None,
        raw_next_step: None,
        raw_delivery_outcome: delivery.map(|d| d.as_str()),
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
    });

    let res = s4_task_close_turn()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)?;
    res
}

/// Authoritative S4 runtime `task.close` tool entrypoint backed by `S4_TASK_CLOSE_TURN`.
pub fn admit_task_close_tool_via_chip(
    rt: &KernelRuntime,
    (target_task_id, caller_task_id, holder): (&str, &str, &str),
    outcome: &str,
    (raw_summary, user_reply, raw_stop_reason, raw_next_step): (
        Option<&str>,
        Option<&str>,
        Option<&str>,
        Option<&str>,
    ),
    raw_delivery_outcome: Option<&str>,
    pending_edits: bool,
) -> Result<(TaskSnapshot, AdmittedCloseTurn), KernelError> {
    let target_snap = rt.store.rebuild_task_snapshot(target_task_id);
    let closing_self = target_task_id == caller_task_id;
    let holder_proj = ha_types::project_id_from_agent_key(holder);
    let target_belongs_to_holder_project = !holder_proj.is_empty()
        && rt
            .get_task(target_task_id)
            .is_some_and(|t| rt.task_belongs_to_project(&t.snapshot, holder_proj));

    let (
        is_shared_main_session,
        unsettled_inbound_ticket_id,
        live_child_ids,
        live_outgoing_ticket_ids,
        delivery_facts,
        delivery_facts_error,
    ) = if let Some(ref snap) = target_snap {
        let shared = KernelRuntime::is_shared_main_session_task(snap);
        let unsettled = collect_unsettled_inbound_ticket_id(rt, snap, closing_self, shared);
        let (kids, tkts, facts, ferr) = {
            let kids = rt.live_child_ids(target_task_id);
            if outcome == "succeeded" {
                let tkts = rt.live_outgoing_ticket_ids(target_task_id);
                let (facts, ferr) = if kids.is_empty() && tkts.is_empty() {
                    match collect_close_turn_delivery_facts(rt, snap, pending_edits) {
                        Ok(f) => (Some(f), None),
                        Err(e) => (None, Some(e)),
                    }
                } else {
                    (None, None)
                };
                (kids, tkts, facts, ferr)
            } else {
                (kids, Vec::new(), None, None)
            }
        };
        (shared, unsettled, kids, tkts, facts, ferr)
    } else {
        (false, None, Vec::new(), Vec::new(), None, None)
    };

    let explicit_delivery_outcome = raw_delivery_outcome
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_raw_delivery_outcome = explicit_delivery_outcome.or_else(|| {
        (!closing_self)
            .then(|| {
                target_snap
                    .as_ref()
                    .and_then(|s| s.delivery_outcome)
                    .map(|d| d.as_str())
            })
            .flatten()
    });

    let mut ctx = CloseTurnContext {
        target_task: target_snap,
        live_child_ids,
        live_outgoing_ticket_ids,
        is_shared_main_session,
        target_belongs_to_holder_project,
        unsettled_inbound_ticket_id,
        delivery_facts,
        delivery_facts_error,
        ..Default::default()
    };
    let req = CloseTurnRequest::new(CloseTurnRequestBody {
        mode: CloseTurnMode::TaskClose,
        target_task_id,
        caller_task_id,
        holder,
        outcome,
        raw_summary,
        user_reply,
        raw_stop_reason,
        raw_next_step,
        raw_delivery_outcome: effective_raw_delivery_outcome,
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
    });

    let admitted = s4_task_close_turn()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)??;
    let snap = ctx
        .target_task
        .take()
        .expect("target_snap validated by S4_TASK_CLOSE_TURN");
    Ok((snap, admitted))
}

/// Authoritative S4 runtime `turn.end` entrypoint backed by `S4_TASK_CLOSE_TURN`.
pub fn admit_turn_end_via_chip(
    rt: &KernelRuntime,
    (expected_snap, caller_task_id, holder): (&TaskSnapshot, &str, &str),
    (outcome, raw_summary, user_summary, raw_delivery_outcome): (
        &str,
        Option<&str>,
        Option<&str>,
        Option<&str>,
    ),
    (checkpoint_title, should_rollback): (Option<&str>, bool),
    (explicit_verdict, raw_report_path): (Option<&str>, Option<&str>),
    (wait_since_board_seq, raw_wake_on_board): (Option<u64>, Option<&str>),
) -> Result<AdmittedCloseTurn, KernelError> {
    let tid = expected_snap.task_id.as_str();
    let current_snap = rt.store.rebuild_task_snapshot(tid);
    let is_reviewer_turn = expected_snap.subagent_role == Some(SubagentRole::Reviewer);
    let current_snap_ref = current_snap.as_ref();
    let journal_entries = rt.store.replay(&rt.store.journal_path(tid));
    let has_committed_review_handoff = is_reviewer_turn
        && caller_task_id == tid
        && current_snap_ref.is_some_and(|cur| {
            journal_entries
                .iter()
                .rev()
                .take_while(|e| {
                    !ha_operators::runtime_wire_op::is_reviewer_turn_boundary_journal_kind(
                        e.kind.as_str(),
                    )
                })
                .any(|e| {
                    e.kind == "task.handoff"
                        && e.data.get("ownerEpoch").and_then(Value::as_u64) == Some(cur.owner_epoch)
                        && e.data.contains_key("reviewReceipt")
                })
        });
    let (report_event, probed_report_file) = if is_reviewer_turn && outcome == "succeeded" {
        let ev = journal_entries
            .iter()
            .rev()
            .find(|e| e.kind == "review.report_written")
            .map(|e| CloseTurnReviewReportEvent {
                report_path: e
                    .data
                    .get("reportPath")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                reviewed_task_id: e
                    .data
                    .get("reviewedTaskId")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                reviewed_delivery_version: e
                    .data
                    .get("reviewedDeliveryVersion")
                    .and_then(Value::as_u64),
            });
        let probed = ev
            .as_ref()
            .and_then(|re| re.report_path.as_deref())
            .map(validate_review_report_file);
        (ev, probed)
    } else {
        (None, None)
    };

    let has_pending_exec = rt.has_pending_managed_exec(tid);
    let has_unread_exec_input = ha_operators::fsm::has_unread_managed_exec_input(&journal_entries);
    let exec_turn_end_gate = ha_operators::fsm::evaluate_turn_end_managed_exec_gate(
        ha_operators::fsm::TurnEndManagedExecGateFacts {
            outcome_is_succeeded: outcome == "succeeded",
            has_pending_managed_exec: has_pending_exec,
            has_unread_managed_exec_input: has_unread_exec_input,
        },
    )
    .map_err(KernelError::Invalid)?;
    if exec_turn_end_gate
        == ha_operators::fsm::TurnEndManagedExecGateAction::RejectUnreadExecCompletion
    {
        let presented_seq = ha_types::committed_input_seq(&journal_entries);
        let unread_texts: Vec<String> = journal_entries
            .iter()
            .filter(|e| {
                e.seq > presented_seq
                    && e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .filter_map(|e| {
                e.data
                    .get("text")
                    .or_else(|| e.data.get("directive"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .collect();
        let mut msg = "托管命令已在本轮推理期间完成并回投结果，你尚未读取该回投，禁止直接通过 turn.end 结束任务。请先阅读刚到达的托管命令输出并完成后续验证或落盘，再调用 turn.end。"
            .to_string();
        if !unread_texts.is_empty() {
            let joined = unread_texts.join("\n---\n");
            let snippet =
                pipeline_runtime::operators::parse_gate::truncate_chars(&joined, 1_200, "…").0;
            msg.push_str("\n\n[刚到达的托管命令回投摘要]\n");
            msg.push_str(&snippet);
        }
        return Err(KernelError::Invalid(msg));
    }

    let has_inflight_delegations =
        exec_turn_end_gate == ha_operators::fsm::TurnEndManagedExecGateAction::ForceWaitForRunningJob
            || rt.has_inflight_delegations(tid);
    let subject_to_breaker = !should_rollback && outcome == "succeeded" && !has_inflight_delegations;
    let requires_engineering_review = if subject_to_breaker {
        rt.task_requires_plan_and_review(tid)
            .map_err(KernelError::Invalid)?
    } else {
        false
    };
    let ticket_issuer = expected_snap
        .ticket_id
        .as_deref()
        .and_then(|id| rt.get_structured_ticket(id))
        .map(|t| t.from_agent_key);
    let parent_agent = expected_snap.parent_task_id.as_deref().and_then(|pid| {
        let st = rt.read_scheduler();
        st.tasks
            .get(pid)
            .and_then(|p| p.agent_key.clone().or_else(|| p.current_owner.clone()))
    });
    let has_valid_recipient = has_valid_review_escalation_recipient(
        expected_snap,
        holder,
        ticket_issuer.as_deref(),
        parent_agent.as_deref(),
    );

    let is_shared_main_session = KernelRuntime::is_shared_main_session_task(expected_snap);
    let holder_turn_policy = lookup_role_policy_for_key(
        holder,
        expected_snap.policy_subagent_role(),
        expected_snap.is_design_member(),
    );
    let will_self_close =
        !should_rollback && !has_inflight_delegations && holder_turn_policy.self_closes_on_turn_end;

    let all_live_child_ids = rt.live_child_ids(tid);
    let (unsettled_inbound_ticket_id, live_child_ids, live_outgoing_ticket_ids, delivery_facts, delivery_facts_error) =
        if will_self_close {
            let unsettled = collect_unsettled_inbound_ticket_id(
                rt,
                expected_snap,
                true,
                is_shared_main_session,
            );
            let kids = all_live_child_ids;
            let tkts = rt.live_outgoing_ticket_ids(tid);
            let (facts, ferr) = if kids.is_empty() && tkts.is_empty() {
                match collect_close_turn_delivery_facts(rt, expected_snap, false) {
                    Ok(f) => (Some(f), None),
                    Err(e) => (None, Some(e)),
                }
            } else {
                (None, None)
            };
            (unsettled, kids, tkts, facts, ferr)
        } else {
            (None, all_live_child_ids, Vec::new(), None, None)
        };

    let parent_prior_valid_rejection_count =
        if expected_snap.subagent_role == Some(SubagentRole::Reviewer) {
            expected_snap
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|pid| rt.store.rebuild_task_snapshot(pid))
                .map(|parent| {
                    summarize_valid_review_round(
                        &parent.review_receipts,
                        Some(parent.task_id.as_str()),
                    )
                    .valid_rejection_count
                })
                .unwrap_or(0)
        } else {
            0
        };

    let ctx = CloseTurnContext {
        target_task: current_snap,
        expected_turn_snapshot: Some(expected_snap.clone()),
        live_child_ids,
        live_outgoing_ticket_ids,
        report_event,
        probed_report_file,
        is_shared_main_session,
        target_belongs_to_holder_project: false,
        unsettled_inbound_ticket_id,
        has_inflight_delegations,
        requires_engineering_review,
        has_valid_review_escalation_recipient: has_valid_recipient,
        delivery_facts,
        delivery_facts_error,
        parent_prior_valid_rejection_count,
        has_committed_review_handoff,
    };
    let req = CloseTurnRequest::new(CloseTurnRequestBody {
        mode: CloseTurnMode::TurnEnd,
        target_task_id: tid,
        caller_task_id,
        holder,
        outcome,
        raw_summary,
        user_reply: user_summary,
        raw_stop_reason: None,
        raw_next_step: None,
        raw_delivery_outcome,
        checkpoint_title,
        should_rollback,
        explicit_verdict,
        raw_report_path,
        wait_since_board_seq,
        raw_wake_on_board,
    });

    let res = s4_task_close_turn()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)?;
    res
}

/// Evaluates & plans a dead-upstream read-only audit dispatch via `S4_DEAD_UPSTREAM_AUDIT_DISPATCH`.
pub fn admit_dead_upstream_audit_dispatch(
    rt: &Arc<KernelRuntime>,
    project_id: &str,
    requested_task_ids: &[String],
    focus: Option<&str>,
) -> Result<AdmittedDeadUpstreamAuditDispatch, KernelError> {
    let st = rt.read_scheduler();
    let ctx = DeadUpstreamAuditDispatchContext {
        tasks: &st.tasks,
        active_ids: &st.active,
        audit_prompt_template: ha_config::DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE,
    };
    let req = DeadUpstreamAuditDispatchRequest {
        project_id: project_id.to_string(),
        requested_task_ids: requested_task_ids.to_vec(),
        focus: focus.map(ToString::to_string),
    };
    let res = s4_dead_upstream_audit_dispatch()
        .run(&ctx, req)
        .map_err(KernelError::Invalid);
    res
}

/// Evaluates & plans Stage-2 Explicit/CEO dead-upstream cleanup handoff via `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF`.
pub fn admit_dead_upstream_cleanup_handoff(
    rt: &Arc<KernelRuntime>,
    audit_task_id: &str,
) -> Result<AdmittedDeadUpstreamCleanupHandoff, KernelError> {
    let st = rt.read_scheduler();
    let ctx = DeadUpstreamCleanupHandoffContext {
        tasks: &st.tasks,
        cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
    };
    let req = DeadUpstreamCleanupHandoffRequest {
        audit_task_id: audit_task_id.to_string(),
    };
    let res = s4_dead_upstream_cleanup_handoff()
        .run(&ctx, req)
        .map_err(KernelError::Invalid);
    res
}

}

pub use s4_execution_impl::*;

#[cfg(test)]
mod cas_retry_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{agent_key_for_project, ConsoleAgentRole};
    use std::path::PathBuf;

    fn make_test_rt(label: &str) -> (PathBuf, Arc<KernelRuntime>, String, String) {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = base.join(format!("cas_retry_ut_{label}_{}", uuid::Uuid::new_v4().simple()));
        let ws = dir.join("ws");
        ha_store::ensure_dir_exists(&ws).expect("create ws");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created_ws = rt.create_workspace_with_machine("CAS", ws.to_str().unwrap(), None, None);
        let proj_id = created_ws.projects[0].id.clone();
        let explicit = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "CAS retry test".into(),
                    directive: "work".into(),
                    agent_key: Some(explicit.clone()),
                    project_id: Some(proj_id),
                    workspace_cwd: Some(ws.to_str().unwrap().into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task")
            .snapshot;
        (dir, rt, task.task_id, explicit)
    }

    #[test]
    fn delivery_cas_retry_succeeds_after_transient_conflict_and_refreshes_snapshot() {
        let (dir, rt, tid, _) = make_test_rt("transient");
        let mut rx = rt.subscribe_events();
        let mut ctx = (0usize, 0usize);
        let res = run_delivery_cas_retry(
            &rt,
            &mut ctx,
            &tid,
            "test_delivery",
            |(attempts, _), attempt| {
                *attempts = attempt;
                if attempt == 1 {
                    Err(KernelError::CasConflict {
                        task_id: tid.clone(),
                        expected: 1,
                        actual: 2,
                    })
                } else {
                    Ok("delivered")
                }
            },
            |(_, refreshed)| *refreshed += 1,
        );
        let (attempts, refreshed) = ctx;
        assert_eq!(res.unwrap(), "delivered");
        assert_eq!(attempts, 2);
        assert_eq!(refreshed, 1);
        let mut anomalies = 0usize;
        while let Ok(frame) = rx.try_recv() {
            if frame.kind == "task.state_anomaly" {
                anomalies += 1;
            }
        }
        assert_eq!(anomalies, 0);
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup");
    }

    #[test]
    fn delivery_cas_retry_exhaustion_broadcasts_task_state_anomaly() {
        let (dir, rt, tid, _) = make_test_rt("exhausted");
        let mut rx = rt.subscribe_events();
        let mut ctx = (0usize, 0usize);
        let res: Result<(), KernelError> = run_delivery_cas_retry(
            &rt,
            &mut ctx,
            &tid,
            "test_delivery",
            |(attempts, _), attempt| {
                *attempts = attempt;
                Err(KernelError::CasConflict {
                    task_id: tid.clone(),
                    expected: attempt as u64,
                    actual: (attempt + 1) as u64,
                })
            },
            |(_, refreshed)| *refreshed += 1,
        );
        let (attempts, refreshed) = ctx;
        assert!(matches!(res, Err(KernelError::CasConflict { .. })));
        assert_eq!(attempts, DELIVERY_CAS_MAX_ATTEMPTS);
        assert_eq!(refreshed, DELIVERY_CAS_MAX_ATTEMPTS);
        let mut saw_exhausted = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.kind == "task.state_anomaly" {
                let payload: Value = serde_json::from_slice(&frame.json_bytes).expect("json");
                if payload["data"]["taskId"] == tid
                    && payload["data"]["reason"] == "delivery_cas_exhausted"
                {
                    saw_exhausted = true;
                }
            }
        }
        assert!(saw_exhausted, "must broadcast task.state_anomaly with delivery_cas_exhausted");
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup");
    }

    #[test]
    fn commit_queue_transition_rejects_cross_owner_epoch_conflict() {
        let (dir, rt, tid, explicit) = make_test_rt("queue_cas");
        // Advance journal owner_epoch with a different owner so cached snapshot triggers RejectCasConflict.
        let mut handoff = BTreeMap::new();
        handoff.insert("toOwner".into(), json!(explicit));
        handoff.insert("ownerEpoch".into(), json!(5));
        handoff.insert("stage".into(), json!("executing"));
        rt.store
            .append(&rt.store.journal_path(&tid), "task.handoff", handoff)
            .expect("append handoff");

        let err = {
            let mut st = rt.write_scheduler();
            let cached = Arc::make_mut(st.tasks.get_mut(&tid).expect("task in cache"));
            cached.current_owner = Some("stale-owner".into());
            cached.owner_epoch = 1;
            commit_queue_transition(&rt, &mut st, &tid)
                .expect_err("cross-owner epoch conflict must fail closed")
        };
        assert!(matches!(
            err,
            KernelError::CasConflict {
                expected: 1,
                actual: 5,
                ..
            }
        ));
        assert!(
            !rt.read_scheduler().queue.iter().any(|q| q == &tid),
            "cross-owner CAS conflict must not enqueue task"
        );
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup");
    }

    #[test]
    fn scheduler_enforces_total_online_project_cap_including_control_plane_without_killing_existing() {
        let (dir, rt, _tid, _explicit) = make_test_rt("total_online_cap");
        let pid = "proj-sched-cap";
        {
            let mut cfg = rt.write_config();
            cfg.project_overrides.insert(
                pid.to_string(),
                ha_types::ProjectConcurrencyConfig {
                    high_concurrency: true,
                    max_concurrency: 2,
                    berserk_mode: false,
                },
            );
        }
        let mk = |task_id: &str, agent_key: &str, role: Option<ha_types::SubagentRole>, status: TaskStatus| {
            let mut s: TaskSnapshot = serde_json::from_value(json!({
                "taskId": task_id,
                "title": task_id,
                "directive": "d",
                "projectId": pid,
                "agentKey": agent_key,
                "currentOwner": agent_key,
                "ownerEpoch": 1,
                "status": status,
                "createdAt": "2026-12-28T00:00:00Z",
                "updatedAt": "2026-12-28T00:00:00Z",
            }))
            .unwrap();
            s.subagent_role = role;
            Arc::new(s)
        };
        // 1 ControlPlane (:explicit) + 1 Worker online = 2/2.
        let exp = mk("t-s-exp", "proj-sched-cap:explicit", None, TaskStatus::Running);
        let w1 = mk(
            "t-s-w1",
            "proj-sched-cap:implicit",
            Some(ha_types::SubagentRole::Worker),
            TaskStatus::Running,
        );
        // 1 queued worker should wait because total online (interactive + worker) == 2 >= cap 2.
        let q_w2 = mk(
            "t-s-w2",
            "proj-sched-cap:implicit",
            Some(ha_types::SubagentRole::Worker),
            TaskStatus::Queued,
        );
        {
            let mut st = rt.write_scheduler();
            st.tasks.insert(exp.task_id.clone(), exp);
            st.tasks.insert(w1.task_id.clone(), w1);
            st.tasks.insert(q_w2.task_id.clone(), q_w2);
            st.active.insert("t-s-exp".into());
            st.active.insert("t-s-w1".into());
            st.queue.push_back("t-s-w2".into());
        }
        let (facts, _) = rt.compute_project_online_concurrency(pid);
        assert_eq!(facts.interactive_online, 1);
        assert_eq!(facts.worker_online, 1);
        assert_eq!(facts.total_online(), 2);
        assert_eq!(facts.available_slots(), 0);
        let admission_at_cap = ha_operators::fsm::evaluate_queue_admission(
            ha_operators::fsm::QueueAdmissionFacts {
                project_cap_reached: facts.total_online() >= facts.max_concurrency,
                ..Default::default()
            },
        );
        assert_eq!(admission_at_cap, ha_operators::fsm::QueueAdmissionDecision::Wait);

        // Lower cap to 1 while 2 are active: neither active task is evicted.
        rt.write_config().project_overrides.insert(
            pid.to_string(),
            ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 1,
                berserk_mode: false,
            },
        );
        assert!(rt.read_scheduler().active.contains("t-s-exp"));
        assert!(rt.read_scheduler().active.contains("t-s-w1"));
        assert_eq!(rt.compute_project_online_concurrency(pid).0.over_capacity_by(), 1);
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup");
    }
}

pub(crate) use transitions::RecordTaskInput;
