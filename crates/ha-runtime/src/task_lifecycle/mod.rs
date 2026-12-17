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

#[derive(Clone, Copy)]
enum QueueCandidateChoice {
    TakeCandidate,
    KeepEarlier,
}

#[derive(Clone, Copy)]
struct QueueCandidateComparisonRule {
    ordering: std::cmp::Ordering,
    choice: QueueCandidateChoice,
}

const QUEUE_CANDIDATE_COMPARISON_TABLE: &[QueueCandidateComparisonRule] = &[
    QueueCandidateComparisonRule {
        ordering: std::cmp::Ordering::Greater,
        choice: QueueCandidateChoice::TakeCandidate,
    },
    QueueCandidateComparisonRule {
        ordering: std::cmp::Ordering::Equal,
        choice: QueueCandidateChoice::KeepEarlier,
    },
    QueueCandidateComparisonRule {
        ordering: std::cmp::Ordering::Less,
        choice: QueueCandidateChoice::KeepEarlier,
    },
];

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

fn append_queue_plan(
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

fn publish_queued(st: &mut RuntimeState, id: &str, queued: TaskSnapshot) {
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
                    match ha_operators::fsm::evaluate_notification_wakeup_coalesce(
                        true,
                        window_ms,
                        Some(0),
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
                let mut worker_active_count = 0usize;
                let mut active_workers_by_proj: HashMap<String, usize> = HashMap::new();
                let mut active_top_implicit_by_proj: HashMap<String, usize> = HashMap::new();
                for aid in &st.active {
                    if let Some(t) = st.tasks.get(aid) {
                        if ha_operators::task_ops::is_task_active_or_scheduled(t) {
                            let slot = ha_operators::fsm::effective_runtime_slot(t);
                            let pol = ha_operators::fsm::lookup_role_policy_for_key(
                                slot,
                                t.subagent_role,
                                t.is_design_member(),
                            );
                            if !pol.is_control_plane_slot && !is_control_plane_role(slot) {
                                worker_active_count += 1;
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
                        // Startup crash-storm gate pauses recovered background tasks, NEVER live
                        // human-origin Explicit/CEO foreground conversations (`P0_USER_FOREGROUND`).
                        let is_paused = (startup_gate_paused
                            && !(is_control_plane && is_direct_user_input))
                            || Self::is_task_inference_paused_in_state(&st, snap);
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
                        let proj_cap = self
                            .resolve_project_concurrency_in_state(
                                &st,
                                snap.project_id.as_deref(),
                            )
                            .max_concurrency
                            .max(1);
                        let admission = ha_operators::fsm::evaluate_queue_admission(
                            ha_operators::fsm::QueueAdmissionFacts {
                                paused: is_paused,
                                dependency_failed: !failed_deps.is_empty(),
                                dependency_waiting,
                                worker_cap_reached: !is_control_plane && at_worker_cap,
                                project_cap_reached: !is_control_plane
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
                    let best = scored_candidates.into_iter().reduce(|earlier, candidate| {
                        let ordering = candidate.1.cmp(&earlier.1);
                        let rule = appsdk_table_engine::find_rule(
                            QUEUE_CANDIDATE_COMPARISON_TABLE,
                            |rule| rule.ordering == ordering,
                        )
                        .expect("queue candidate comparison table must have unique rows")
                        .expect("queue candidate comparison table must cover every ordering");
                        match rule.choice {
                            QueueCandidateChoice::TakeCandidate => candidate,
                            QueueCandidateChoice::KeepEarlier => earlier,
                        }
                    });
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
                let (code, reason) = if has_dead_producer_dep {
                    (
                        "upstream_dependency_unrecoverable_no_producer",
                        format!(
                            "上游依赖任务已终结且无后续事实生产者（{}），下游任务无法继续等待并显式失败；恢复责任人：{recovery_owner}",
                            failed_deps.join(", ")
                        ),
                    )
                } else {
                    (
                        "upstream_dependency_failed",
                        format!(
                            "上游依赖任务已失败或停止（{}），下游任务无法继续执行并显式失败；恢复责任人：{recovery_owner}",
                            failed_deps.join(", ")
                        ),
                    )
                };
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
mod sese_sched_recovery_ticket_regression_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;

    fn mk_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
        let dir = std::env::temp_dir()
            .join(format!("ha-sese-reg-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, true), dir)
    }

    /// P0-1: Mid-turn external `task.input` MUST NOT be skipped by `finalize_turn`'s
    /// `LiveTurnContext.seen_journal_len`, `S4_TASK_WAKEUP` MUST set `pending_requeue` on active
    /// tasks, and `ActiveTaskGuard::drop` MUST atomically `Reopen + Enqueue` a terminal/closed
    /// session when a mid-turn wakeup arrived (while never requeuing a `Waiting`/`Blocked` session).
    #[test]
    fn p0_1_midturn_input_preserved_and_active_guard_reopens_closed_main_session() {
        let (rt, dir) = mk_runtime("p0-1");
        let explicit_key = "proj-p01:explicit".to_string();
        let main = rt
            .create_task(
                TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "第一轮初始请求".into(),
                    project_id: Some("proj-p01".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = main.task_id.clone();
        let jpath = rt.store.journal_path(&tid);

        // Turn 1 starts: record `task.started` and capture `journal_len_at_start`.
        let mut st_ev = BTreeMap::new();
        st_ev.insert("holder".into(), Value::String(explicit_key.clone()));
        rt.store.append(&jpath, "task.started", st_ev).unwrap();
        let journal_len_at_start = rt.store.count_journal_entries(&jpath);
        rt.write_state().active.insert(tid.clone());

        // Mid-turn: external wakeup arrives via `wake_task_with_input_with_source` while active!
        let woke = rt
            .wake_task_with_input_with_source(
                &tid,
                "MIDTURN_EXTERNAL_CALLBACK_PAYLOAD",
                "delegated_task_outcome",
                Some("子任务完成回执"),
                "comm_send",
            )
            .unwrap();
        assert!(woke);
        assert!(
            rt.read_state().pending_requeue.contains(&tid),
            "S4_TASK_WAKEUP must mark pending_requeue when waking an active task"
        );

        // Turn 1 emits its own output & closes as succeeded (never having seen the mid-turn input).
        let mut txt_ev = BTreeMap::new();
        txt_ev.insert("text".into(), Value::String("第一轮输出".into()));
        rt.store.append(&jpath, "model.text", txt_ev).unwrap();
        ha_operators::task_ops::task_close_op(
            &rt.store,
            &tid,
            &explicit_key,
            &[ha_types::TaskAuthorityRole::Admin],
            "succeeded",
            Some("第一轮收口"),
        )
        .unwrap();

        let frozen_system = KernelRuntime::assemble_static_prompt_for_role(
            ConsoleAgentRole::Explicit, None, main.workspace_cwd.as_deref(),
        );
        let warm_ctx = crate::LiveTurnContext {
            inbox: Default::default(),
            holder: explicit_key.clone(),
            role: ConsoleAgentRole::Explicit,
            workspace_cwd: main.workspace_cwd.clone(),
            checkpoint_count: 1,
            seen_journal_len: journal_len_at_start,
            messages: vec![
                ha_types::ModelMessage {
                    role: ha_types::MessageRole::System,
                    content: frozen_system.clone(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ha_types::ModelMessage {
                    role: ha_types::MessageRole::User,
                    content: "第一轮初始请求".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ha_types::ModelMessage {
                    role: ha_types::MessageRole::Assistant,
                    content: "第一轮输出".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
        };
        rt.finalize_turn(&tid, Some(warm_ctx));

        // Simulate `ActiveTaskGuard::drop` at the exit of Turn 1 (sync test -> stays in `st.queue`).
        drop(ActiveTaskGuard {
            rt: Arc::clone(&rt),
            task_id: tid.clone(),
            done: Arc::new(Notify::new()),
        });

        let reopened_snap = rt.get_task(&tid).unwrap().snapshot;
        assert_eq!(
            reopened_snap.status,
            TaskStatus::Queued,
            "ActiveTaskGuard::drop must reopen and enqueue closed session with pending mid-turn input"
        );
        assert_ne!(reopened_snap.stage, Some(TaskStage::Closed));
        assert!(rt.read_state().queue.iter().any(|q| q == &tid));

        // Assemble Turn 2 context: MUST preserve warm prefix AND include mid-turn input!
        let (assembled, _) = rt.assemble_turn_context(
            &tid,
            &reopened_snap,
            &explicit_key,
            ConsoleAgentRole::Explicit,
        ).unwrap();
        assert_eq!(assembled[0].content, frozen_system);
        let joined = assembled
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("MIDTURN_EXTERNAL_CALLBACK_PAYLOAD"),
            "mid-turn task.input must NOT be erased by finalize_turn seen_journal_len: {joined}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closed_shared_main_session_is_not_reopened_for_requeue_without_new_input() {
        let (rt, dir) = mk_runtime("closed-main-no-new-input");
        let explicit_key = "proj-no-new-input:explicit".to_string();
        let main = rt
            .create_task(
                TaskCreateInput {
                    title: "显式主会话已完成本轮".into(),
                    directive: "已处理的请求".into(),
                    project_id: Some("proj-no-new-input".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = main.task_id.clone();
        rt.store
            .append(&rt.store.journal_path(&tid), "task.started", BTreeMap::new())
            .unwrap();
        ha_operators::task_ops::task_close_op(
            &rt.store,
            &tid,
            &explicit_key,
            &[ha_types::TaskAuthorityRole::Admin],
            "succeeded",
            Some("本轮已完成"),
        )
        .unwrap();
        let closed_snapshot = rt.store.rebuild_task_snapshot(&tid).unwrap();
        rt.write_state()
            .tasks
            .insert(tid.clone(), closed_snapshot);
        rt.write_state().pending_requeue.insert(tid.clone());
        rt.write_state().active.insert(tid.clone());

        drop(ActiveTaskGuard {
            rt: Arc::clone(&rt),
            task_id: tid.clone(),
            done: Arc::new(Notify::new()),
        });

        let closed = rt.get_task(&tid).unwrap().snapshot;
        assert_eq!(closed.status, TaskStatus::Succeeded);
        assert_eq!(closed.stage, Some(TaskStage::Closed));
        assert!(rt.read_state().queue.iter().all(|queued| queued != &tid));
        assert_eq!(
            rt.store
                .replay(&rt.store.journal_path(&tid))
                .iter()
                .filter(|event| event.kind == "task.reopened")
                .count(),
            0,
            "a stale pending_requeue marker must not reopen a closed turn without unconsumed task.input"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P0-2:
    /// 1) When an Explicit Main Session is `Waiting` (`ask.user`) and an older closed task exists,
    ///    incoming `create_task(auto_dispatch=true)` MUST route to the single open `Waiting` Main
    ///    Session (parking in Priority Inbox without wiping `pending_approval`) — NEVER reopening
    ///    the older closed task into a split-brain 2nd Main Session!
    /// 2) Phase 4 watchdog MUST NOT burn `wake_count` while the Main Session is `Waiting` on human.
    /// 3) When an Implicit session is `Blocked` (`ask.agent`), a new dispatch to `:implicit` MUST
    ///    create a fresh Implicit task instead of dropping the new directive onto the blocked session.
    #[tokio::test]
    async fn p0_2_waiting_explicit_prevents_split_brain_and_blocked_implicit_creates_new_task() {
        let (rt, dir) = mk_runtime("p0-2");
        let ws = rt.create_workspace("P02WS", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Seed an older CLOSED task for `explicit_key` + a current OPEN `Waiting` Main Session.
        let old_exp = rt
            .create_task(
                TaskCreateInput {
                    title: "旧关闭会话".into(),
                    directive: "历史任务".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.close_task_by_actor(&old_exp.task_id, &explicit_key, Some("旧任务已关闭"))
            .unwrap();

        let cur_exp = rt
            .create_task(
                TaskCreateInput {
                    title: "当前显式主会话".into(),
                    directive: "当前对话".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.escalate_task_blocked_with_options(
            &cur_exp.task_id,
            ha_types::ApprovalKind::Feedback,
            "请确认发布窗口？",
            &["立即发布".into()],
            &explicit_key,
        )
        .unwrap();
        assert_eq!(
            rt.get_task(&cur_exp.task_id).unwrap().snapshot.status,
            TaskStatus::Waiting
        );

        // Incoming cross-project ticket wakeup targeting `explicit_key`:
        let routed = rt
            .create_task(
                TaskCreateInput {
                    title: "Ticket [tkt-ext-01] 跨项目协助".into(),
                    directive: "URGENT_CROSS_PROJECT_DIRECTIVE".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some("tkt-ext-01".into()),
                    creator_id: Some("global:ceo".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        assert_eq!(
            routed.task_id, cur_exp.task_id,
            "MUST select current open Waiting Main Session, never resurrect old closed session"
        );
        assert_eq!(
            rt.get_task(&old_exp.task_id).unwrap().snapshot.stage,
            Some(TaskStage::Closed),
            "old closed session must remain Closed (zero split-brain)"
        );
        assert!(
            routed.pending_approval.is_some(),
            "Waiting Main Session pending_approval must stay intact"
        );
        let inbox = rt.list_inbox_items(Some(&explicit_key), None, true);
        assert!(
            inbox
                .iter()
                .any(|it| it.summary.contains("URGENT_CROSS_PROJECT_DIRECTIVE")),
            "directive arriving while Main Session is Waiting must be durably parked in Priority Inbox"
        );

        // Phase 4 orphan ticket watchdog must NOT burn wake_count while Main Session is Waiting.
        let stale_ts = (chrono::Utc::now() - chrono::Duration::minutes(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut tdata = BTreeMap::new();
        tdata.insert("ticketId".into(), Value::String("tkt-wait-hold-01".into()));
        tdata.insert("projectId".into(), Value::String(proj_id.clone()));
        tdata.insert("kind".into(), Value::String("simple".into()));
        tdata.insert("title".into(), Value::String("等待期间孤儿票".into()));
        tdata.insert("description".into(), Value::String("desc".into()));
        tdata.insert("status".into(), Value::String("open".into()));
        tdata.insert("assigneeAgentKey".into(), Value::String(explicit_key.clone()));
        tdata.insert("fromAgentKey".into(), Value::String("user".into()));
        tdata.insert("createdAt".into(), Value::String(stale_ts.clone()));
        tdata.insert("updatedAt".into(), Value::String(stale_ts));
        rt.store
            .append(&rt.tickets_journal_path_for_test(), "ticket.created", tdata)
            .unwrap();
        let rep = rt.inspect_task_anomalies();
        assert!(rep["wokenOrphanTickets"].as_array().unwrap().is_empty());
        assert!(
            !rt.read_state()
                .patrol_woken_parents
                .contains_key("orphan_ticket:tkt-wait-hold-01"),
            "wake_count must not increment while Explicit Main Session is Waiting on human"
        );

        // Blocked Implicit session must NOT swallow a new dispatch with the same title/ticket.
        let imp_blocked = rt
            .create_task(
                TaskCreateInput {
                    title: "编译验证任务".into(),
                    directive: "旧阻塞指令".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some("tkt-imp-01".into()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.escalate_task_agent_ask(
            &imp_blocked.task_id,
            "内部阻塞请示",
            &[],
            &implicit_key,
        )
        .unwrap();

        let imp_fresh = rt
            .create_task(
                TaskCreateInput {
                    title: "编译验证任务".into(),
                    directive: "FRESH_IMPLICIT_DIRECTIVE".into(),
                    project_id: Some(proj_id),
                    ticket_id: Some("tkt-imp-01".into()),
                    creator_id: Some(explicit_key),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        assert_ne!(
            imp_fresh.task_id, imp_blocked.task_id,
            "dispatching to Implicit while previous session is Blocked must create a fresh task"
        );
        assert_eq!(imp_fresh.directive, "FRESH_IMPLICIT_DIRECTIVE");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-1 & P1-2:
    /// 1) Concurrent `create_structured_ticket` calls serialize under `tickets.alloc.lock` with zero
    ///    ID collisions and persist `"ticket.created"` before `create_task`.
    /// 2) Ticketless same-project dispatch rejects invalid `dependsOn` before persistence,
    ///    leaving both the Task set and the external Ticket set unchanged.
    #[tokio::test]
    async fn p1_1_and_p1_2_atomic_ticket_alloc_and_failed_dispatch_orphan_ticket_rollback() {
        let (rt, dir) = mk_runtime("p1-12");
        let ws = rt.create_workspace("P12WS", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        // 1) 6 concurrent threads creating structured tickets -> 6 distinct monotonic IDs.
        let mut handles = Vec::new();
        for idx in 0..6 {
            let rt_c = Arc::clone(&rt);
            let pid_c = proj_id.clone();
            handles.push(std::thread::spawn(move || {
                rt_c.create_structured_ticket_with_wakeup_opt(
                    &pid_c,
                    "simple",
                    &format!("并发建票测试-{idx}"),
                    "验证 alloc.lock 互斥分配",
                    None,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    None,
                    &[],
                    None,
                    true,
                )
                .unwrap()
                .ticket_id
            }));
        }
        let mut ids: HashSet<String> = HashSet::new();
        for h in handles {
            assert!(
                ids.insert(h.join().unwrap()),
                "concurrent create_structured_ticket must never allocate duplicate ticket_id"
            );
        }
        assert_eq!(ids.len(), 6);

        // 2) Same-project dispatch is ticketless; a missing dependency must leave no Task or Ticket.
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);
        let parent_imp = rt
            .create_task(
                TaskCreateInput {
                    title: "隐式父任务".into(),
                    directive: "orchestrate".into(),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let mut bad_args = BTreeMap::new();
        bad_args.insert("title".into(), json!("依赖缺失的 Worker"));
        bad_args.insert("directive".into(), json!("执行子任务"));
        bad_args.insert("subagentRole".into(), json!("worker"));
        bad_args.insert("dependsOn".into(), json!(["task-does-not-exist"]));
        let tickets_before = rt.list_structured_tickets(None);
        let tasks_before = rt.read_state().tasks.len();
        let failed_res = rt
            .handle_kernel_tool(
                &parent_imp.task_id,
                &parent_imp,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "c-bad-dep".into(),
                    name: "task.create".into(),
                    arguments: bad_args,
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!failed_res.ok);

        assert_eq!(rt.list_structured_tickets(None), tickets_before);
        assert_eq!(rt.read_state().tasks.len(), tasks_before);
        assert!(failed_res.output.contains("task-does-not-exist"), "{}", failed_res.output);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same stalled evidence requests one restart. The old turn exits through its guard,
    /// then the same task starts again and retains its original checkpoint.
    #[tokio::test]
    async fn p1_3_stall_restarts_same_task_once_after_guard_releases() {
        let (rt, dir) = mk_runtime("p1-3");
        let implicit_key = "proj-p13:implicit".to_string();
        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "待命父任务".into(),
                    directive: "IMMUTABLE_PARENT_DIRECTIVE".into(),
                    project_id: Some("proj-p13".into()),
                    creator_id: Some("proj-p13:explicit".into()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "卡滞子任务".into(),
                    directive: "IMMUTABLE_CHILD_DIRECTIVE".into(),
                    project_id: Some("proj-p13".into()),
                    parent_task_id: Some(parent.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let original_checkpoint = ha_operators::checkpoint_op::commit_checkpoint(
            &rt.store,
            &child.task_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "progress".into(),
                summary: "原任务恢复锚点".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .unwrap();
        // Put parent into Delegated Standby (`Succeeded`, `stage != Closed`).
        ha_operators::checkpoint_op::commit_checkpoint(
            &rt.store,
            &parent.task_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "进入零槽位待命".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .unwrap();
        rt.store
            .append(
                &rt.store.journal_path(&child.task_id),
                "task.started",
                BTreeMap::new(),
            )
            .unwrap();
        let (abort_tx, abort_rx) = watch::channel(false);
        let done = Arc::new(Notify::new());
        {
            let p_reb = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
            let c_reb = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
            assert_eq!(p_reb.status, TaskStatus::Succeeded);
            assert!(
                c_reb.checkpoints.iter().any(|checkpoint| {
                    checkpoint.checkpoint_id == original_checkpoint.checkpoint_id
                }),
                "the original checkpoint must exist before stall recovery starts"
            );
            let mut st = rt.write_state();
            st.tasks.insert(parent.task_id.clone(), p_reb);
            st.tasks.insert(child.task_id.clone(), c_reb);
            st.active.insert(child.task_id.clone());
            st.abort_txs.insert(child.task_id.clone(), abort_tx);
            st.done_notifies
                .insert(child.task_id.clone(), Arc::clone(&done));
        }

        let mut events = rt.subscribe_events();
        let guard = ActiveTaskGuard {
            rt: Arc::clone(&rt),
            task_id: child.task_id.clone(),
            done,
        };
        let future_now = chrono::Utc::now() + chrono::Duration::seconds(600);
        let alerted = rt.detect_stalled_active_tasks_at(300, future_now);
        assert_eq!(alerted, vec![child.task_id.clone()]);
        assert!(*abort_rx.borrow(), "a confirmed stall must request a controlled stop");
        assert!(
            rt.read_state().pending_requeue.contains(&child.task_id),
            "the active lease must be requeued only after its guard exits"
        );
        assert!(
            rt.detect_stalled_active_tasks_at(300, future_now).is_empty(),
            "the same evidence must never cancel the in-flight recovery twice"
        );
        let owner_epoch = rt
            .get_task(&child.task_id)
            .expect("the stalled task must remain readable before restart")
            .snapshot
            .owner_epoch;
        rt.run_task_with_abort(&child.task_id, owner_epoch, abort_rx).await;
        drop(guard);

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(event) = events.recv().await {
                    if event["kind"] == "task.started"
                        && event["data"]["taskId"] == child.task_id
                    {
                        break;
                    }
                }
            }
        })
        .await
        .expect("ActiveTaskGuard must actually start another turn for the same task");
        let resumed_snapshot = rt
            .get_task_full(&child.task_id)
            .expect("the same task must remain readable after the restart")
            .snapshot;
        let (resumed_context, _) = rt.assemble_turn_context(
            &child.task_id,
            &resumed_snapshot,
            &implicit_key,
            ConsoleAgentRole::Implicit,
        ).unwrap();
        let resumed_context_text = resumed_context
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            resumed_context_text.contains("原任务恢复锚点")
                && resumed_context_text.contains(&original_checkpoint.checkpoint_id),
            "the restarted same-task context must reload the original checkpoint from Journal"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(event) = events.recv().await {
                    if event["kind"] == "task.updated"
                        && event["data"]["taskId"] == child.task_id
                        && rt.get_task(&child.task_id).is_some_and(|t| {
                            t.snapshot.stage == Some(TaskStage::Closed)
                        })
                    {
                        break;
                    }
                }
            }
        })
        .await
        .expect("the restarted task must complete through the normal Runtime path");

        let child_journal = rt.store.replay(&rt.store.journal_path(&child.task_id));
        assert_eq!(
            child_journal
                .iter()
                .filter(|entry| entry.kind == "task.started")
                .count(),
            2,
            "the original task must be executed again exactly once"
        );
        let child_after = rt.get_task_full(&child.task_id).unwrap().snapshot;
        assert!(child_after.checkpoints.iter().any(|checkpoint| {
            checkpoint.checkpoint_id == original_checkpoint.checkpoint_id
        }), "the original checkpoint must remain durable in the task Journal");
        assert_eq!(child_after.status, TaskStatus::Succeeded);

        let woken_parent = rt.get_task(&parent.task_id).unwrap().snapshot;
        assert_eq!(
            woken_parent.status,
            TaskStatus::Succeeded,
            "stall recovery must not wake the standby parent"
        );
        assert_eq!(
            woken_parent.directive, "IMMUTABLE_PARENT_DIRECTIVE",
            "stall recovery must preserve the parent directive"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-4: `drain_queue` enforces per-project `max_concurrency` AND
    /// `MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT` (8), while exempting foreground control-plane
    /// sessions and allowing subagents under those 8 Implicit sessions to run without deadlock.
    #[tokio::test]
    async fn p1_4_drain_queue_enforces_project_concurrency_and_implicit_session_cap() {
        let (rt, dir) = mk_runtime("p1-4");
        rt.set_project_concurrency("proj-cap2", Some(false), Some(2));
        rt.set_project_concurrency("proj-imp8", Some(true), Some(16));

        // 1) Enqueue 4 Implicit tasks in `proj-cap2` (max_concurrency = 2) + 1 control-plane Explicit task.
        let mut cap2_workers = Vec::new();
        for i in 0..4 {
            let t = rt
                .create_task(
                    TaskCreateInput {
                        title: format!("cap2-worker-{i}"),
                        directive: "work".into(),
                        project_id: Some("proj-cap2".into()),
                        agent_key: Some("proj-cap2:implicit".into()),
                        initial_owner: Some("proj-cap2:implicit".into()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            rt.enqueue_without_drain(&t.task_id).unwrap();
            cap2_workers.push(t.task_id);
        }
        {
            let mut st = rt.write_state();
            for tid in &cap2_workers[..2] {
                st.queue.retain(|q| q != tid);
                st.active.insert(tid.clone());
                // A queue claim reserves capacity before `task.started` is persisted.
                st.tasks.get_mut(tid).unwrap().status = TaskStatus::Queued;
            }
        }
        let exp_fg = rt
            .create_task(
                TaskCreateInput {
                    title: "cap2-explicit-fg".into(),
                    directive: "foreground".into(),
                    project_id: Some("proj-cap2".into()),
                    creator_id: Some("user".into()),
                    agent_key: Some("proj-cap2:explicit".into()),
                    initial_owner: Some("proj-cap2:explicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.enqueue_without_drain(&exp_fg.task_id).unwrap();

        let other_proj_worker = rt
            .create_task(
                TaskCreateInput {
                    title: "other-proj-worker".into(),
                    directive: "work".into(),
                    project_id: Some("proj-other".into()),
                    agent_key: Some("proj-other:implicit".into()),
                    initial_owner: Some("proj-other:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.enqueue_without_drain(&other_proj_worker.task_id).unwrap();

        rt.drain_queue();
        {
            let st = rt.read_state();
            assert!(
                !st.active.contains(&cap2_workers[2]) && !st.active.contains(&cap2_workers[3]),
                "3rd & 4th workers in proj-cap2 MUST stay queued when proj_cap=2 is saturated"
            );
            assert!(
                st.active.contains(&exp_fg.task_id),
                "control-plane Explicit task must bypass project worker cap"
            );
            assert!(
                st.active.contains(&other_proj_worker.task_id),
                "sibling project worker must not be blocked by proj-cap2 saturation"
            );
        }

        // 2) `MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT` (8) vs Subagent non-starvation:
        {
            let mut st = rt.write_state();
            st.active.clear();
            st.queue.clear();
        }
        let mut imp8_ids = Vec::new();
        for i in 0..9 {
            let t = rt
                .create_task(
                    TaskCreateInput {
                        title: format!("imp8-top-{i}"),
                        directive: "orchestrate".into(),
                        project_id: Some("proj-imp8".into()),
                        agent_key: Some("proj-imp8:implicit".into()),
                        initial_owner: Some("proj-imp8:implicit".into()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            imp8_ids.push(t.task_id);
        }
        let sub_worker = rt
            .create_task(
                TaskCreateInput {
                    title: "imp8-sub-worker".into(),
                    directive: "leaf work".into(),
                    project_id: Some("proj-imp8".into()),
                    parent_task_id: Some(imp8_ids[0].clone()),
                    agent_key: Some("proj-imp8:implicit".into()),
                    initial_owner: Some("proj-imp8:implicit".into()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        {
            let mut st = rt.write_state();
            for tid in &imp8_ids[..8] {
                st.active.insert(tid.clone());
                // Reserved sessions count toward admission before their runtime starts.
                st.tasks.get_mut(tid).unwrap().status = TaskStatus::Queued;
            }
        }
        rt.enqueue_without_drain(&imp8_ids[8]).unwrap();
        rt.enqueue_without_drain(&sub_worker.task_id).unwrap();

        rt.drain_queue();
        {
            let st = rt.read_state();
            assert!(
                !st.active.contains(&imp8_ids[8]) && st.queue.iter().any(|q| q == &imp8_ids[8]),
                "9th top-level Implicit session must be held in queue by MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT=8"
            );
            assert!(
                st.active.contains(&sub_worker.task_id),
                "leaf subagent MUST still be admitted when 8 top-level Implicit sessions are active"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn drain_queue_prefers_bottleneck_score_and_keeps_fifo_on_ties() {
        let (rt, dir) = mk_runtime("queue-bottleneck-priority");
        rt.set_project_concurrency("proj-queue-priority", Some(true), Some(8));

        let mut candidates = Vec::new();
        for name in ["earlier-low", "higher-first", "higher-second"] {
            let task = rt
                .create_task(
                    TaskCreateInput {
                        title: name.into(),
                        directive: "schedule through drain_queue".into(),
                        project_id: Some("proj-queue-priority".into()),
                        agent_key: Some("proj-queue-priority:implicit".into()),
                        initial_owner: Some("proj-queue-priority:implicit".into()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            rt.enqueue_without_drain(&task.task_id).unwrap();
            candidates.push(task.task_id);
        }

        for (candidate, count) in [(&candidates[1], 2), (&candidates[2], 2)] {
            for index in 0..count {
                rt.create_task(
                    TaskCreateInput {
                        title: format!("downstream-{candidate}-{index}"),
                        directive: "keep candidate as a bottleneck".into(),
                        project_id: Some("proj-queue-priority".into()),
                        agent_key: Some("proj-queue-priority:implicit".into()),
                        initial_owner: Some("proj-queue-priority:implicit".into()),
                        depends_on: vec![candidate.clone()],
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap();
            }
        }

        let reserved_slots = rt.effective_max_concurrency().max(2).saturating_sub(1);
        let mut blockers = Vec::new();
        for index in 0..reserved_slots {
            blockers.push(
                rt.create_task(
                    TaskCreateInput {
                        title: format!("existing-worker-{index}"),
                        directive: "hold one runtime slot".into(),
                        project_id: Some(format!("proj-existing-worker-{index}")),
                        agent_key: Some(format!("proj-existing-worker-{index}:implicit")),
                        initial_owner: Some(format!("proj-existing-worker-{index}:implicit")),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot
                .task_id,
            );
        }
        {
            let mut state = rt.write_state();
            for blocker in blockers {
                state.active.insert(blocker.clone());
                state.tasks.get_mut(&blocker).unwrap().status = TaskStatus::Queued;
            }
        }

        rt.drain_queue();

        let state = rt.read_state();
        assert!(
            state.active.contains(&candidates[1]),
            "a higher bottleneck score must outrank an earlier low-score queue item"
        );
        assert!(
            !state.active.contains(&candidates[2]),
            "equal combined scores must keep the earlier queue candidate"
        );
        assert!(
            !state.active.contains(&candidates[0])
                && state.queue.iter().any(|task_id| task_id == &candidates[0]),
            "lower bottleneck candidates must remain queued"
        );

        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn enqueue_failed_dependency_and_independent_worker(
        rt: &Arc<KernelRuntime>,
        project_id: &str,
    ) -> (String, String) {
        let upstream = rt
            .create_task(
                TaskCreateInput {
                    title: "failed upstream".into(),
                    directive: "already failed".into(),
                    project_id: Some(project_id.into()),
                    agent_key: Some(format!("{project_id}:implicit")),
                    initial_owner: Some(format!("{project_id}:implicit")),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&upstream.task_id),
                "task.failed",
                BTreeMap::new(),
            )
            .unwrap();
        rt.write_state().tasks.insert(
            upstream.task_id.clone(),
            rt.store.rebuild_task_snapshot(&upstream.task_id).unwrap(),
        );
        let dependent = rt
            .create_task(
                TaskCreateInput {
                    title: "dependent failure".into(),
                    directive: "must persist failed dependency".into(),
                    project_id: Some(project_id.into()),
                    agent_key: Some(format!("{project_id}:implicit")),
                    initial_owner: Some(format!("{project_id}:implicit")),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    depends_on: vec![upstream.task_id],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let independent = rt
            .create_task(
                TaskCreateInput {
                    title: "independent worker".into(),
                    directive: "must execute once".into(),
                    project_id: Some(project_id.into()),
                    agent_key: Some(format!("{project_id}:implicit")),
                    initial_owner: Some(format!("{project_id}:implicit")),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.enqueue_without_drain(&dependent.task_id).unwrap();
        rt.enqueue_without_drain(&independent.task_id).unwrap();
        (dependent.task_id, independent.task_id)
    }

    async fn wait_until_task_succeeds(rt: &KernelRuntime, task_id: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if rt.get_task(task_id).unwrap().snapshot.status == TaskStatus::Succeeded {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("independent queued worker should complete");
    }

    fn assert_one_started_event(rt: &KernelRuntime, task_id: &str) {
        let started = rt
            .store
            .replay(&rt.store.journal_path(task_id))
            .iter()
            .filter(|event| event.kind == "task.started")
            .count();
        assert_eq!(started, 1, "independent worker must start exactly once");
        let state = rt.read_state();
        assert!(
            !state.active.contains(task_id),
            "completed worker must leave active"
        );
        assert!(
            !state.abort_txs.contains_key(task_id),
            "completed worker must release cancel channel"
        );
        assert!(
            !state.done_notifies.contains_key(task_id),
            "completed worker must release completion notification"
        );
    }

    /// A durable failed-dependency transition must return to the same drain loop so unrelated
    /// work starts once without depending on another queue notification.
    #[tokio::test]
    async fn p1_01_successful_dependency_failure_write_advances_independent_worker() {
        let (rt, dir) = mk_runtime("p1-01-success");
        let (dependent_id, independent_id) =
            enqueue_failed_dependency_and_independent_worker(&rt, "proj-p1-01-success");

        rt.drain_queue();
        wait_until_task_succeeds(&rt, &independent_id).await;

        assert_eq!(
            rt.get_task(&dependent_id).unwrap().snapshot.status,
            TaskStatus::Failed
        );
        assert_one_started_event(&rt, &independent_id);
        assert!(!rt.read_state().queue.iter().any(|id| id == &independent_id));
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A failed dependency journal write is attempted once per drain call; its task remains
    /// recoverable while an independent ready task still starts and completes exactly once.
    #[tokio::test]
    async fn p1_01_failed_dependency_write_defers_only_that_task_and_advances_worker() {
        let (rt, dir) = mk_runtime("p1-01-write-error");
        let (dependent_id, independent_id) =
            enqueue_failed_dependency_and_independent_worker(&rt, "proj-p1-01-write-error");
        let dependent_journal = rt.store.journal_path(&dependent_id);
        std::fs::remove_file(&dependent_journal).unwrap();
        std::fs::create_dir(&dependent_journal).unwrap();

        rt.drain_queue();
        wait_until_task_succeeds(&rt, &independent_id).await;

        let state = rt.read_state();
        assert!(state.queue.iter().any(|id| id == &dependent_id));
        assert!(!state.active.contains(&dependent_id));
        assert!(state.queue.iter().all(|id| id != &independent_id));
        drop(state);
        assert_one_started_event(&rt, &independent_id);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-02: In a non-yielding scheduling batch, reservations count before any spawned runtime
    /// can write `task.started`, so a project cap of two admits only two of four ready workers.
    #[tokio::test(flavor = "current_thread")]
    async fn p1_02_batch_claims_respect_project_cap_before_runtime_start() {
        let (rt, dir) = mk_runtime("p1-02");
        rt.set_project_concurrency("proj-p1-02", Some(false), Some(2));
        let mut worker_ids = Vec::new();
        for index in 0..4 {
            let worker = rt
                .create_task(
                    TaskCreateInput {
                        title: format!("ready worker {index}"),
                        directive: "work".into(),
                        project_id: Some("proj-p1-02".into()),
                        agent_key: Some("proj-p1-02:implicit".into()),
                        initial_owner: Some("proj-p1-02:implicit".into()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            rt.enqueue_without_drain(&worker.task_id).unwrap();
            worker_ids.push(worker.task_id);
        }

        // `drain_queue` runs synchronously; on current_thread the spawned runtimes cannot start
        // until this test yields, exposing the claim-to-start admission window deterministically.
        rt.drain_queue();

        let st = rt.read_state();
        let claimed = worker_ids
            .iter()
            .filter(|id| st.active.contains(*id))
            .count();
        assert_eq!(claimed, 2, "only the project cap may be reserved in this batch");
        assert_eq!(st.queue.len(), 2, "the remaining ready workers must stay queued");
        assert!(worker_ids.iter().filter(|id| st.active.contains(*id)).all(|id| {
            st.tasks.get(id).map(|task| task.status == TaskStatus::Queued).unwrap_or(false)
        }), "claimed tasks are reserved before task.started changes their status");

        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-5: Cross-machine `ClusterTicketReport` ("completed") settles the originating structured
    /// Ticket on `ActiveCeo` via `resolve_or_reject_ticket`, and `LocalPresident` resolving its
    /// local remote-origin ticket automatically emits a durable `ClusterTicketReport`.
    #[tokio::test]
    async fn p1_5_cross_machine_ticket_report_settles_origin_structured_ticket() {
        let dir_ceo = std::env::temp_dir()
            .join(format!("ha-sese-p15-ceo-{}", uuid::Uuid::new_v4().simple()));
        let dir_pres = std::env::temp_dir()
            .join(format!("ha-sese-p15-pres-{}", uuid::Uuid::new_v4().simple()));
        let proj_dir = dir_pres.join("ws");
        std::fs::create_dir_all(&dir_ceo).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(
            dir_ceo.join("node.json"),
            json!({ "nodeId": "ceo-node", "role": "active_ceo", "leaseEpoch": 3 }).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir_pres.join("node.json"),
            json!({ "nodeId": "pres-node", "role": "local_president", "leaseEpoch": 3 }).to_string(),
        )
        .unwrap();

        let rt_ceo = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir_ceo.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let rt_pres = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir_pres.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let ws = rt_pres.create_workspace("PresWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        let origin_task = rt_ceo
            .create_task(
                TaskCreateInput {
                    title: "跨机诊断任务".into(),
                    directive: "在远端机器核查构建环境".into(),
                    project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    task_kind: Some(ha_types::TaskKind::Simple),
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let disp_res = rt_ceo
            .dispatch_cross_machine_ticket(
                "pres-node",
                &origin_task.task_id,
                &proj_id,
                "跨机诊断任务",
                "在远端机器核查构建环境",
                "simple",
                &[],
                None,
                Some("origin-cross-machine-ticket-1".into()),
            )
            .unwrap();
        let dispatch: ha_operators::cluster_op::ClusterTicketDispatch =
            serde_json::from_value(disp_res["dispatch"].clone()).unwrap();

        let acc = rt_pres
            .receive_cross_machine_ticket_dispatch(dispatch)
            .unwrap();
        let local_tkt_id = acc["localTicketId"].as_str().unwrap().to_string();

        let explicit_pres = ha_types::default_explicit_agent_for_project(&proj_id);
        rt_pres
            .resolve_or_reject_ticket(&local_tkt_id, &explicit_pres, false, "远端构建环境验证全部通过")
            .unwrap();
        let outbox = rt_pres.cluster_status().pending_outbox;
        assert_eq!(
            outbox.len(),
            1,
            "resolving remote-origin local ticket while offline must queue ClusterTicketReport in pending_outbox"
        );
        let report: ha_operators::cluster_op::ClusterTicketReport =
            serde_json::from_value(outbox[0].payload.clone()).unwrap();
        assert_eq!(report.ticket_id, "origin-cross-machine-ticket-1");
        assert_eq!(report.status, "completed");

        let applied = rt_ceo.receive_cross_machine_ticket_report(report).unwrap();
        assert_eq!(applied["localTicketSettled"], json!(true));
        let settled = rt_ceo
            .get_structured_ticket("origin-cross-machine-ticket-1")
            .expect("origin ticket exists");
        assert_eq!(settled.status, ha_types::TicketStatus::Resolved);
        assert_eq!(settled.from_task_id.as_deref(), Some(origin_task.task_id.as_str()));
        assert_eq!(
            settled.resolution.as_deref(),
            Some("远端构建环境验证全部通过")
        );

        let _ = std::fs::remove_dir_all(&dir_ceo);
        let _ = std::fs::remove_dir_all(&dir_pres);
    }

    #[test]
    fn midturn_task_outcome_consumed_live_prevents_requeue_on_guard_drop() {
        let (rt, dir) = mk_runtime("live-consumed-no-requeue");
        let implicit_key = "proj-live-nr:implicit".to_string();
        let leader = rt
            .create_task(
                TaskCreateInput {
                    title: "Leader".into(),
                    directive: "Wait for children".into(),
                    project_id: Some("proj-live-nr".into()),
                    creator_id: Some("proj-live-nr:explicit".into()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = leader.task_id.clone();
        let jpath = rt.store.journal_path(&tid);
        rt.store
            .append(
                &jpath,
                "task.started",
                BTreeMap::from([("holder".into(), Value::String(implicit_key.clone()))]),
            )
            .unwrap();
        rt.write_state().active.insert(tid.clone());

        let woke = rt
            .wake_task_with_correlated_input(
                &tid,
                "CHILD-1-DONE-PAYLOAD",
                "delegated_task_outcome",
                Some("子任务已完成"),
                "task_outcome",
                Some("ev-live-nr-1"),
            )
            .unwrap();
        assert!(woke);
        assert!(rt.read_state().pending_requeue.contains(&tid));
        assert!(rt.has_unconsumed_midturn_input(&tid));

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (mut msgs, mut layout) = rt
            .assemble_turn_context(&tid, &snap, &implicit_key, ConsoleAgentRole::Implicit)
            .unwrap();
        let budget = ha_operators::context_op::budget::Budget::for_window(131072, 0, &[]);
        rt.append_pending_swarm_inputs(&tid, &mut layout, &mut msgs, &budget, None)
            .unwrap();
        assert!(msgs.iter().any(|m| m.content.contains("CHILD-1-DONE-PAYLOAD")));
        rt.confirm_inbox_notices(&tid, &implicit_key, &mut layout.inbox)
            .unwrap();
        assert!(
            !rt.has_unconsumed_midturn_input(&tid),
            "live-consumed task_outcome must clear unconsumed midturn state"
        );
        rt.store
            .append(
                &jpath,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), Value::String("ckpt-yield-live".into())),
                    ("outcome".into(), Value::String("succeeded".into())),
                    ("title".into(), Value::String("handed off".into())),
                    ("summary".into(), Value::String("waiting".into())),
                    ("taskStatus".into(), json!(TaskStatus::Succeeded)),
                    ("taskStage".into(), json!(TaskStage::Executing)),
                ]),
            )
            .unwrap();
        let yielded = rt.store.rebuild_task_snapshot(&tid).unwrap();
        rt.write_state().tasks.insert(tid.clone(), yielded);

        drop(ActiveTaskGuard {
            rt: Arc::clone(&rt),
            task_id: tid.clone(),
            done: Arc::new(Notify::new()),
        });
        assert!(
            !rt.read_state().pending_requeue.contains(&tid),
            "already-consumed task_outcome must auto-clear pending_requeue"
        );
        assert!(
            !rt.read_state().queue.iter().any(|q| q == &tid),
            "already-consumed task_outcome must NOT trigger a duplicate wakeup"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn notification_coalesce_window_aggregates_and_autoclears_when_consumed() {
        let (rt, dir) = mk_runtime("coalesce-window");
        rt.set_notification_coalesce_window(std::time::Duration::from_millis(120));
        let implicit_key = "proj-coal:implicit".to_string();

        // Part A: 3 rapid task_outcome notifications within window coalesce into ONE wake
        let task_a = rt
            .create_task(
                TaskCreateInput {
                    title: "Coalesce A".into(),
                    directive: "Wait".into(),
                    project_id: Some("proj-coal".into()),
                    creator_id: Some("proj-coal:explicit".into()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid_a = task_a.task_id.clone();
        let jpath_a = rt.store.journal_path(&tid_a);
        rt.store
            .append(
                &jpath_a,
                "task.started",
                BTreeMap::from([("holder".into(), Value::String(implicit_key.clone()))]),
            )
            .unwrap();
        rt.store
            .append(
                &jpath_a,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), Value::String("ckpt-yield-a".into())),
                    ("outcome".into(), Value::String("succeeded".into())),
                    ("title".into(), Value::String("handed off".into())),
                    ("summary".into(), Value::String("waiting".into())),
                    ("taskStatus".into(), json!(TaskStatus::Succeeded)),
                    ("taskStage".into(), json!(TaskStage::Executing)),
                ]),
            )
            .unwrap();
        let yielded_a = rt.store.rebuild_task_snapshot(&tid_a).unwrap();
        {
            let mut st = rt.write_state();
            st.tasks.insert(tid_a.clone(), yielded_a);
            st.last_notification_wake_at
                .insert(tid_a.clone(), Instant::now());
        }

        for i in 1..=3 {
            let woke = rt
                .wake_task_with_correlated_input(
                    &tid_a,
                    &format!("CHILD-{i}-DONE"),
                    "delegated_task_outcome",
                    Some("done"),
                    "task_outcome",
                    Some(&format!("ev-coal-{i}")),
                )
                .unwrap();
            assert!(woke);
        }
        assert!(rt.read_state().pending_coalesced_wakes.contains_key(&tid_a));
        assert!(!rt.read_state().queue.iter().any(|q| q == &tid_a));
        let reopens_before = rt
            .store
            .replay(&jpath_a)
            .iter()
            .filter(|e| e.kind == "task.reopened")
            .count();
        assert_eq!(reopens_before, 0, "coalesced notifications must not reopen immediately");

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let reopens_after = rt
            .store
            .replay(&jpath_a)
            .iter()
            .filter(|e| e.kind == "task.reopened")
            .count();
        assert_eq!(reopens_after, 1, "3 notifications in window must coalesce into 1 wake");

        // Part B: Pending coalesced wake auto-clears when notification was already confirmed consumed
        let task_b = rt
            .create_task(
                TaskCreateInput {
                    title: "Coalesce B".into(),
                    directive: "Wait".into(),
                    project_id: Some("proj-coal".into()),
                    creator_id: Some("proj-coal:explicit".into()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid_b = task_b.task_id.clone();
        let jpath_b = rt.store.journal_path(&tid_b);
        rt.store
            .append(
                &jpath_b,
                "task.started",
                BTreeMap::from([("holder".into(), Value::String(implicit_key.clone()))]),
            )
            .unwrap();
        rt.store
            .append(
                &jpath_b,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), Value::String("ckpt-yield-b".into())),
                    ("outcome".into(), Value::String("succeeded".into())),
                    ("title".into(), Value::String("handed off".into())),
                    ("summary".into(), Value::String("waiting".into())),
                    ("taskStatus".into(), json!(TaskStatus::Succeeded)),
                    ("taskStage".into(), json!(TaskStage::Executing)),
                ]),
            )
            .unwrap();
        let yielded_b = rt.store.rebuild_task_snapshot(&tid_b).unwrap();
        {
            let mut st = rt.write_state();
            st.tasks.insert(tid_b.clone(), yielded_b.clone());
            st.last_notification_wake_at
                .insert(tid_b.clone(), Instant::now());
        }
        rt.wake_task_with_correlated_input(
            &tid_b,
            "EARLY-CONSUMED",
            "delegated_task_outcome",
            Some("done"),
            "task_outcome",
            Some("ev-early-1"),
        )
        .unwrap();
        assert!(rt.read_state().pending_coalesced_wakes.contains_key(&tid_b));

        // Consume via context + confirm_inbox_notices BEFORE the 120ms timer fires
        let (mut msgs_b, mut layout_b) = rt
            .assemble_turn_context(&tid_b, &yielded_b, &implicit_key, ConsoleAgentRole::Implicit)
            .unwrap();
        let budget = ha_operators::context_op::budget::Budget::for_window(131072, 0, &[]);
        rt.append_pending_swarm_inputs(&tid_b, &mut layout_b, &mut msgs_b, &budget, None)
            .unwrap();
        rt.confirm_inbox_notices(&tid_b, &implicit_key, &mut layout_b.inbox)
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!rt.read_state().pending_coalesced_wakes.contains_key(&tid_b));
        let reopens_b = rt
            .store
            .replay(&jpath_b)
            .iter()
            .filter(|e| e.kind == "task.reopened")
            .count();
        assert_eq!(reopens_b, 0, "consumed notification timer must auto-clear with zero wakes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn consumed_ticket_wakeup_clears_pending_requeue_on_waiting_guard_drop() {
        let (rt, dir) = mk_runtime("consumed-ticket-wake");
        rt.notification_coalesce_window_ms
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
        let ceo_task = rt
            .create_task(
                TaskCreateInput {
                    title: "CEO shared control loop".into(),
                    directive: "coordinate".into(),
                    project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                    creator_id: Some("user".into()),
                    agent_key: Some(ceo_key.clone()),
                    initial_owner: Some(ceo_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = ceo_task.task_id.clone();
        let jpath = rt.store.journal_path(&tid);
        rt.store
            .append(
                &jpath,
                "task.started",
                BTreeMap::from([("holder".into(), Value::String(ceo_key.clone()))]),
            )
            .unwrap();
        rt.write_state().active.insert(tid.clone());
        let active_guard = ActiveTaskGuard {
            rt: Arc::clone(&rt),
            task_id: tid.clone(),
            done: Arc::new(Notify::new()),
        };

        // While turn is active, a ticket_wakeup arrives and marks pending_requeue.
        let woke = rt
            .wake_task_with_correlated_input(
                &tid,
                "[Ticket 结案回执 tkt-1 · 已退回 · 作用域仅限项目「proj-a」]",
                "ticket.callback: tkt-1",
                None,
                "ticket_wakeup",
                Some("ev:ticket_wakeup:proj-a:explicit:tkt-1:99"),
            )
            .unwrap();
        assert!(woke);
        assert!(rt.read_state().pending_requeue.contains(&tid));

        // During the same turn, context presentation confirms that the wakeup notice was already seen.
        let snap_now = rt.get_task(&tid).unwrap().snapshot;
        let (mut msgs, mut layout) = rt
            .assemble_turn_context(&tid, &snap_now, &ceo_key, ConsoleAgentRole::Ceo)
            .unwrap();
        let budget = ha_operators::context_op::budget::Budget::for_window(131072, 0, &[]);
        rt.append_pending_swarm_inputs(&tid, &mut layout, &mut msgs, &budget, None)
            .unwrap();
        rt.confirm_inbox_notices(&tid, &ceo_key, &mut layout.inbox)
            .unwrap();

        // Task yields cleanly to Waiting -> guard drop must NOT re-wake CEO.
        rt.store
            .append(
                &jpath,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), Value::String("ckpt-wait-ceo".into())),
                    ("outcome".into(), Value::String("waiting".into())),
                    ("title".into(), Value::String("yielded".into())),
                    ("summary".into(), Value::String("waiting".into())),
                    ("taskStatus".into(), json!(TaskStatus::Waiting)),
                    ("taskStage".into(), json!(TaskStage::Executing)),
                ]),
            )
            .unwrap();
        let waited_snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert_eq!(waited_snap.status, TaskStatus::Waiting);
        rt.write_state().tasks.insert(tid.clone(), waited_snap);

        drop(active_guard);

        assert!(
            !rt.read_state().pending_requeue.contains(&tid),
            "already-consumed ticket_wakeup MUST clear pending_requeue when yielding to Waiting"
        );
        assert!(
            !rt.read_state().queue.iter().any(|q| q == &tid),
            "already-consumed ticket_wakeup MUST NOT re-enqueue Waiting CEO task"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
