//! Owns task admission, queue draining, and active execution resource cleanup.
//! `create`, `queries`, and `transitions` provide lifecycle operations around `drain_queue`.
//! Schedules execution into `turn_loop`; domain transitions and journal persistence
//! remain with `ha-operators` and `ha-store`.
use super::*;
use ha_operators::fsm::task_fsm_op::{pending_wake_plan, StartFailure};
use ha_operators::fsm::{evaluate_task_transition, TaskOp, TaskOpContext};

mod create;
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

fn commit_queue_transition(
    rt: &KernelRuntime,
    st: &mut RuntimeState,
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
    let queued = rt.store.with_task_journal(id, |journal| {
        let current = journal.rebuild_task_snapshot(id)
            .ok_or_else(|| KernelError::UnknownTask(id.into()))?;
        if current.owner_epoch != cached.owner_epoch {
            return Err(KernelError::CasConflict {
                task_id: id.into(), expected: cached.owner_epoch, actual: current.owner_epoch,
            });
        }
        let paused = KernelRuntime::is_task_inference_paused_in_state(st, &current);
        let plan = if pending {
            let Some(plan) = pending_wake_plan(
                &current,
                KernelRuntime::is_shared_main_session_task(&current),
                rt.has_unconsumed_midturn_input(id),
                paused,
            ).map_err(KernelError::Invalid)? else {
                return Ok(None);
            };
            plan
        } else {
            let ctx = TaskOpContext { is_paused: paused, ..Default::default() };
            let Ok(plan) = evaluate_task_transition(&current, TaskOp::Enqueue, &ctx) else {
                return Ok(None);
            };
            plan
        };
        append_queue_plan(journal, id, plan, "pending_requeue_after_turn").map(Some)
    })??;
    st.pending_requeue.remove(id);
    let Some(queued) = queued else { return Ok(false) };
    publish_queued(st, id, queued);
    Ok(true)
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

pub(crate) fn publish_queued(st: &mut RuntimeState, id: &str, queued: TaskSnapshot) {
    st.tasks.insert(id.into(), queued);
    if !st.queue.iter().any(|queued_id| queued_id == id) {
        st.queue.push_back(id.into());
    }
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        let (requeued, idle_agent_with_queue, coalesce_delay) = {
            let mut st = self.rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(&self.task_id);
            st.abort_txs.remove(&self.task_id);
            st.done_notifies.remove(&self.task_id);
            st.last_notification_wake_at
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
                    let window_ms = self
                        .rt
                        .notification_coalesce_window_ms
                        .load(std::sync::atomic::Ordering::Relaxed);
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
                                    self.rt.report_admission_error(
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
                        &mut st,
                        &self.task_id,
                    );
                    match commit_queue_transition(&self.rt, &mut st, &self.task_id) {
                        Ok(queued) => (queued, None),
                        Err(err) => {
                            self.rt.report_admission_error(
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
                KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &ak, None);
                let is_user_facing =
                    ha_operators::fsm::lookup_role_policy_for_key(&ak, None, false)
                        .can_emit_user_chat;
                let still_active = st.active.iter().any(|aid| {
                    st.tasks
                        .get(aid)
                        .map(|t| ha_operators::fsm::effective_runtime_slot(t) == ak.as_str())
                        .unwrap_or(false)
                });
                let has_queued = st.queued_prompts.iter().any(|q| q.agent_key == ak);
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
            if tokio::runtime::Handle::try_current().is_ok() {
                let rt = Arc::clone(&self.rt);
                tokio::spawn(async move {
                    rt.flush_queued_prompts_if_agent_idle(&ak).await;
                });
            }
        }
    }
}

impl KernelRuntime {
    pub(crate) fn cancel_coalesced_notification_wake_in_state(
        st: &mut RuntimeState,
        task_id: &str,
    ) {
        if let Some(handle) = st.pending_coalesced_wakes.remove(task_id) {
            handle.abort();
        }
    }

    pub(crate) fn schedule_coalesced_notification_wake(
        self: &Arc<Self>,
        task_id: &str,
        delay_ms: u64,
    ) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            let queued = {
                let mut st = self.write_state();
                Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
                st.last_notification_wake_at
                    .insert(task_id.to_string(), Instant::now());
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
                        self.report_admission_error(task_id, StartFailure::Requeue, &err);
                        false
                    }
                }
            };
            if queued {
                self.drain_queue();
            }
            return;
        };

        let mut st = self.write_state();
        if st.pending_coalesced_wakes.contains_key(task_id) {
            return;
        }
        let rt = Arc::clone(self);
        let tid = task_id.to_string();
        let join = handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            let should_wake = rt.has_unconsumed_midturn_input(&tid);
            let enqueued = {
                let mut st = rt.write_state();
                st.pending_coalesced_wakes.remove(&tid);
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
                        st.last_notification_wake_at
                            .insert(tid.clone(), Instant::now());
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
                                rt.report_admission_error(&tid, StartFailure::Requeue, &err);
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
        let mut st = self.write_state();
        let epoch = st.tasks.get(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?.owner_epoch;
        if st.done_notifies.contains_key(task_id) || !st.active.insert(task_id.into()) {
            return Err(KernelError::Invalid(format!("task {task_id} already active")));
        }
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
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .startup_inference_gate
            .paused;
        loop {
            // Minimum worker concurrency floor is ALWAYS 2 (never 0 or 1), so nodes never deadlock.
            // Never auto-freeze or throttle inference based on provider health.
            let effective_max = self.effective_max_concurrency().max(2);
            let (picked_with_abort, failed_dep_blocks, preempt_txs) = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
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
                let mut active_workers_by_proj: HashMap<String, usize> = HashMap::new();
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
                                t.subagent_role,
                                t.is_design_member(),
                            );
                            if !pol.is_control_plane_slot && !is_control_plane_role(slot) {
                                worker_active_count += 1;
                                let is_bg_maint = ha_operators::fsm::is_background_maintenance_role(
                                    pol.base_role,
                                ) || t.is_memory_background();
                                if is_bg_maint {
                                    bg_maintenance_active_count += 1;
                                } else {
                                    fg_worker_active_count += 1;
                                    let pkey = ha_types::canonical_project_id(
                                        t.project_id
                                            .as_deref()
                                            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                                    )
                                    .to_string();
                                    *active_workers_by_proj.entry(pkey.clone()).or_insert(0) += 1;
                                    if pol.profile == ha_operators::fsm::RoleProfileId::Implicit {
                                        *active_top_implicit_by_proj.entry(pkey).or_insert(0) += 1;
                                    }
                                }
                            }
                        }
                    }
                }
                let at_worker_cap = worker_active_count >= effective_max;
                if st.queue.is_empty() {
                    (None, Vec::new(), Vec::new())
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
                        let Some(snap) = st.tasks.get(tid) else {
                            continue;
                        };
                        let eff_holder = ha_operators::fsm::effective_runtime_slot(snap);
                        let eff_policy = ha_operators::fsm::lookup_role_policy_for_key(
                            eff_holder,
                            snap.subagent_role,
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
                                dep_opt,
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
                                                    dep_opt,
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
                        let mut active_bg_for_holder: Vec<String> = Vec::new();
                        let mut has_active_human = false;
                        if !allows_concurrent {
                            for aid in &st.active {
                                if let Some(at) = st.tasks.get(aid) {
                                    let genuinely_running =
                                        ha_operators::task_ops::is_task_active_or_scheduled(at);
                                    if genuinely_running
                                        && ha_operators::fsm::effective_runtime_slot(at)
                                            == eff_holder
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
                            &st,
                            snap.project_id.as_deref(),
                        );
                        let proj_cap = ha_operators::fsm::evaluate_project_swarm_concurrency_policy(
                            &proj_cfg,
                        )
                        .effective_worker_queue_cap;
                        let is_bg_maintenance = ha_operators::fsm::is_background_maintenance_role(
                            eff_policy.base_role,
                        ) || snap.is_memory_background();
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
                                project_cap_reached: !is_control_plane
                                    && !is_bg_maintenance
                                    && active_workers_by_proj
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
                                        >= Self::MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT,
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
                        let priority_rule = appsdk_table_engine::find_rule(
                            ha_operators::fsm::EXPLICIT_PRIORITY_TABLE,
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
                        st.abort_txs.insert(tid.clone(), abort_tx);
                        st.done_notifies.insert(tid.clone(), Arc::clone(&done_notify));
                        if let Some(ak) = st.tasks.get(&tid).and_then(|t| t.agent_key.clone()) {
                            Self::mark_agent_busy_in_state(&mut st, &ak);
                        }
                        Some((tid, epoch, abort_rx, done_notify))
                    });
                    (picked, failed_dep_blocks, preempt_txs)
                }
            };
            for tx in preempt_txs {
                let _ = tx.send(true);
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
                    let mut st = self.write_state();
                    st.queue.retain(|id| id != &blocked_tid);
                    st.pending_requeue.remove(&blocked_tid);
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(&blocked_tid) {
                        rebuilt_failed = Some(rebuilt.clone());
                        st.tasks.insert(blocked_tid.clone(), rebuilt);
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
                                let _ = self.wake_idle_ticket_holder_for_delivery(
                                    &recovery_owner,
                                    failed_snap.project_id.as_deref(),
                                    code,
                                    &notice,
                                    failure_event_id.as_deref(),
                                );
                            }
                        } else {
                            let target_proj = failed_snap
                                .project_id
                                .as_deref()
                                .map(ha_types::canonical_project_id);
                            let mgr_tid = {
                                let st = self.read_state();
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
                                let _ = self.wake_task_with_correlated_input(
                                    tid,
                                    &notice,
                                    code,
                                    Some(&progress),
                                    "framework_watchdog",
                                    failure_event_id.as_deref(),
                                );
                            } else {
                                let _ = self.wake_idle_ticket_holder_for_delivery(
                                    &recovery_owner,
                                    failed_snap.project_id.as_deref(),
                                    code,
                                    &notice,
                                    failure_event_id.as_deref(),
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
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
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
                let _ = rt.inspect_task_anomalies();
                rt.drain_queue();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn drain_queue_enforces_shared_2_slot_background_cap_and_foreground_busy_throttling() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bg-cap-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        cfg.max_concurrent_tasks = 8;
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("BgThrottleWs", dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let imp_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let mk_bg = |title: &str, agent: &str| {
            rt.create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: title.into(),
                    directive: "background check".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(agent.into()),
                    initial_owner: Some(agent.into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id
        };
        let mk_fg = |idx: usize| {
            rt.create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: format!("fg-worker-{idx}"),
                    directive: "foreground work".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(imp_key.clone()),
                    initial_owner: Some(imp_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id
        };

        let bg1 = mk_bg("[巡检] bg-1", "global:patrol");
        let bg2 = mk_bg("[记忆审计] bg-2", "global:memory");
        let bg3 = mk_bg("[巡检] bg-3", "global:patrol");

        // 1. Foreground idle (fg == 0), 2 background slots already active -> bg3 stays queued!
        let (g_bg1, _, _) = rt.reserve_direct_turn(&bg1).unwrap();
        let (g_bg2, _, _) = rt.reserve_direct_turn(&bg2).unwrap();
        rt.enqueue(&bg3).unwrap();
        assert!(
            !rt.read_state().active.contains(&bg3)
                && rt.read_state().queue.iter().any(|q| q == &bg3),
            "3rd background task must wait in queue when 2 background slots are active"
        );

        // 2. Release bg2 (1 bg active) while 1 foreground worker is active -> allowed_bg_slots == 1 -> bg3 still waits!
        let fg1 = mk_fg(1);
        let (g_fg1, _, _) = rt.reserve_direct_turn(&fg1).unwrap();
        drop(g_bg2);
        rt.drain_queue();
        assert!(
            !rt.read_state().active.contains(&bg3)
                && rt.read_state().queue.iter().any(|q| q == &bg3),
            "background cap must drop to 1 when foreground worker is active"
        );

        // 3. Foreground near saturation (7 of 8 slots active, 0 bg active) -> allowed_bg_slots == 0 -> bg3 yields completely!
        let mut extra_fg_guards = Vec::new();
        for idx in 2..=7 {
            let fid = mk_fg(idx);
            extra_fg_guards.push(rt.reserve_direct_turn(&fid).unwrap().0);
        }
        drop(g_bg1);
        rt.drain_queue();
        assert!(
            !rt.read_state().active.contains(&bg3)
                && rt.read_state().queue.iter().any(|q| q == &bg3),
            "routine background patrol/memory must yield (cap=0) when foreground is near saturation"
        );

        // 4. Foreground becomes idle -> bg3 is immediately admitted and runs!
        drop(extra_fg_guards);
        drop(g_fg1);
        rt.drain_queue();
        for _ in 0..40 {
            if !rt.read_state().queue.iter().any(|q| q == &bg3) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        assert!(
            !rt.read_state().queue.iter().any(|q| q == &bg3),
            "bg3 must drain once foreground becomes idle"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}


