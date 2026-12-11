//! Owns task admission, queue draining, and active execution resource cleanup.
//! `create`, `queries`, and `transitions` provide lifecycle operations around `drain_queue`.
//! Schedules execution into `turn_loop`; domain transitions and journal persistence
//! remain with `ha-operators` and `ha-store`.
use super::*;

mod create;
mod queries;
mod transitions;

pub use create::CreateTrustLevel;

struct ActiveTaskGuard {
    rt: Arc<KernelRuntime>,
    task_id: String,
    done: Arc<Notify>,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        let (requeued, idle_agent_with_queue) = {
            let mut st = self.rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(&self.task_id);
            st.abort_txs.remove(&self.task_id);
            st.done_notifies.remove(&self.task_id);
            let agent_key_opt = st
                .tasks
                .get(&self.task_id)
                .and_then(|t| t.agent_key.clone());
            // Single authoritative FSM gate (`TaskOp::Enqueue`): NEVER silently requeue a task
            // that just entered `Waiting`/`Blocked(requires_human=true)`, `Closed`, terminal, or paused!
            let can_requeue = st
                .tasks
                .get(&self.task_id)
                .map(|t| {
                    let is_paused = KernelRuntime::is_task_inference_paused_in_state(&st, t);
                    ha_operators::fsm::evaluate_task_transition(
                        t,
                        ha_operators::fsm::TaskOp::Enqueue,
                        &ha_operators::fsm::TaskOpContext {
                            is_paused,
                            ..Default::default()
                        },
                    )
                    .is_ok()
                })
                .unwrap_or(false);
            let requeued = if st.pending_requeue.remove(&self.task_id) {
                if can_requeue && !st.queue.iter().any(|id| id == &self.task_id) {
                    st.queue.push_back(self.task_id.clone());
                    true
                } else {
                    false
                }
            } else {
                false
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
            (requeued, idle_agent)
        };
        self.done.notify_waiters();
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
    /// DAG `depends_on` + `writeScope` mutex + bottleneck-first two-level concurrency scheduler.
    pub(crate) fn drain_queue(self: &Arc<Self>) {
        if self.is_restarting_freeze() {
            return;
        }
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
                // concurrency caps and NEVER queue behind workers. Only count genuinely BUSY
                // (`TaskStatus::Running`) non-control-plane tasks (never idle/waiting/blocked).
                let worker_active_count = st
                    .active
                    .iter()
                    .filter(|aid| {
                        st.tasks
                            .get(*aid)
                            .map(|t| {
                                t.status == TaskStatus::Running
                                    && !is_control_plane_role(
                                        ha_operators::fsm::effective_runtime_slot(t),
                                    )
                            })
                            .unwrap_or(false)
                    })
                    .count();
                let at_worker_cap = worker_active_count >= effective_max;
                if st.queue.is_empty() {
                    (None, Vec::new(), Vec::new())
                } else {
                    let active_scopes: Vec<(Option<String>, Vec<String>)> = st
                        .active
                        .iter()
                        .filter_map(|aid| {
                            st.tasks
                                .get(aid)
                                .map(|t| (t.workspace_cwd.clone(), t.write_scope.clone()))
                        })
                        .collect();
                    let mut failed_dep_blocks: Vec<(String, Vec<String>, String)> = Vec::new();
                    let mut preempt_bg_ids: Vec<String> = Vec::new();
                    let mut best: Option<(usize, usize)> = None; // (queue_idx, bottleneck_score)
                    for (idx, tid) in st.queue.iter().enumerate() {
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
                        if startup_gate_paused && !(is_control_plane && is_direct_user_input) {
                            continue;
                        }
                        if Self::is_task_inference_paused_in_state(&st, snap) {
                            continue;
                        }
                        let failed_deps: Vec<String> = snap
                            .depends_on
                            .iter()
                            .filter(|dep_id| {
                                st.tasks
                                    .get(*dep_id)
                                    .map(|d| {
                                        matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped)
                                    })
                                    .unwrap_or(true)
                            })
                            .cloned()
                            .collect();
                        if !failed_deps.is_empty() {
                            let owner = snap
                                .current_owner
                                .clone()
                                .or_else(|| snap.agent_key.clone())
                                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                            failed_dep_blocks.push((tid.clone(), failed_deps, owner));
                            continue;
                        }
                        let deps_ok = snap.depends_on.iter().all(|dep_id| {
                            st.tasks
                                .get(dep_id)
                                .map(|d| {
                                    matches!(
                                        d.status,
                                        TaskStatus::Succeeded | TaskStatus::ReadyForReview
                                    )
                                })
                                .unwrap_or(false)
                        });
                        if !deps_ok {
                            continue;
                        }
                        if active_scopes.iter().any(|(acwd, s)| {
                            ha_operators::dag_sched_op::write_scopes_conflict_in_workspaces(
                                snap.workspace_cwd.as_deref(),
                                &snap.write_scope,
                                acwd.as_deref(),
                                s,
                            )
                        }) {
                            continue;
                        }
                        if at_worker_cap && !is_control_plane {
                            continue;
                        }
                        let allows_concurrent = eff_policy.allows_concurrent_runtime;
                        if !allows_concurrent {
                            let mut has_active_human = false;
                            let mut active_bg_for_holder: Vec<String> = Vec::new();
                            for aid in &st.active {
                                if let Some(at) = st.tasks.get(aid) {
                                    let genuinely_running = !at.archived
                                        && at.stage != Some(TaskStage::Closed)
                                        && matches!(
                                            at.status,
                                            TaskStatus::Running
                                                | TaskStatus::Queued
                                                | TaskStatus::Created
                                        );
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
                            match ha_operators::fsm::evaluate_control_plane_preemption(
                                ha_operators::fsm::ControlPlanePreemptionFacts {
                                    is_control_plane,
                                    incoming_is_human_origin: is_direct_user_input,
                                    has_active_human_turn: has_active_human,
                                    has_active_background_turn: !active_bg_for_holder.is_empty(),
                                },
                            ) {
                                ha_operators::fsm::ControlPlanePreemptionAction::AdmitImmediately => {}
                                ha_operators::fsm::ControlPlanePreemptionAction::PreemptActiveBackground => {
                                    for bid in active_bg_for_holder {
                                        if !preempt_bg_ids.contains(&bid) {
                                            preempt_bg_ids.push(bid);
                                        }
                                    }
                                    continue;
                                }
                                ha_operators::fsm::ControlPlanePreemptionAction::SerializeWait => {
                                    continue;
                                }
                            }
                        }
                        let _ = snap.project_id.as_deref();
                        let base_score = ha_operators::dag_sched_op::bottleneck_score(tid, &st.tasks);
                        let priority_bonus = ha_operators::fsm::resolve_explicit_queue_priority_bonus(
                            is_control_plane,
                            is_direct_user_input,
                        );
                        let score = base_score.saturating_add(priority_bonus);
                        if best.map(|(_, s)| score > s).unwrap_or(true) {
                            best = Some((idx, score));
                        }
                    }
                    let mut preempt_txs = Vec::new();
                    for bid in preempt_bg_ids {
                        st.pending_requeue.insert(bid.clone());
                        if let Some(tx) = st.abort_txs.get(&bid).cloned() {
                            preempt_txs.push(tx);
                        }
                    }
                    let picked = best.and_then(|(i, _)| {
                        let tid = st.queue.remove(i)?;
                        let (abort_tx, abort_rx) = watch::channel(false);
                        let done_notify = Arc::new(Notify::new());
                        st.active.insert(tid.clone());
                        st.abort_txs.insert(tid.clone(), abort_tx);
                        st.done_notifies.insert(tid.clone(), Arc::clone(&done_notify));
                        Some((tid, abort_rx, done_notify))
                    });
                    (picked, failed_dep_blocks, preempt_txs)
                }
            };
            for tx in preempt_txs {
                let _ = tx.send(true);
            }
            for (blocked_tid, failed_deps, _owner) in failed_dep_blocks {
                // Passive Framework Invariant: an upstream dependency failure is a real failure,
                // NOT a synthetic human approval. Fail the downstream task explicitly instead of
                // fabricating a `Feedback` approval card.
                let reason = format!(
                    "上游依赖任务已失败或停止（{}），下游任务无法继续执行并显式失败",
                    failed_deps.join(", ")
                );
                let mut fm = BTreeMap::new();
                fm.insert(
                    "code".into(),
                    Value::String("upstream_dependency_failed".into()),
                );
                fm.insert("message".into(), Value::String(reason.clone()));
                fm.insert("retryable".into(), Value::Bool(false));
                let _ = self
                    .store
                    .append(&self.store.journal_path(&blocked_tid), "task.failed", fm);
                {
                    let mut st = self.write_state();
                    st.queue.retain(|id| id != &blocked_tid);
                    st.pending_requeue.remove(&blocked_tid);
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(&blocked_tid) {
                        st.tasks.insert(blocked_tid.clone(), rebuilt);
                    }
                }
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": blocked_tid, "status": "failed", "reason": "upstream_dependency_failed" }),
                );
                self.notify_dag_reevaluation(&blocked_tid, "upstream_dep_failed");
            }
            let Some((tid, abort_rx, done_notify)) = picked_with_abort else { break };
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.active.remove(&tid);
                st.abort_txs.remove(&tid);
                st.done_notifies.remove(&tid);
                st.queue.push_front(tid);
                break;
            };
            let rt = Arc::clone(self);
            handle.spawn(async move {
                let guard = ActiveTaskGuard {
                    rt: Arc::clone(&rt),
                    task_id: tid.clone(),
                    done: done_notify,
                };
                rt.run_task_with_abort(&tid, abort_rx).await;
                drop(guard);
                rt.notify_dag_reevaluation(&tid, "task_completed");
                let _ = rt.inspect_task_anomalies();
                rt.drain_queue();
            });
        }
    }
}
