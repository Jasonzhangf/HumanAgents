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
                let role = ha_types::ConsoleAgentRole::from_agent_key(&ak);
                let is_user_facing = matches!(
                    role,
                    ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                );
                let still_active = st.active.iter().any(|aid| {
                    st.tasks
                        .get(aid)
                        .map(|t| {
                            t.agent_key.as_deref() == Some(ak.as_str())
                                || t.current_owner.as_deref() == Some(ak.as_str())
                        })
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
        if self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .startup_inference_gate
            .paused
        {
            return;
        }
        loop {
            // Minimum worker concurrency floor is ALWAYS 2 (never 0 or 1), so nodes never deadlock.
            // Never auto-freeze or throttle inference based on provider health.
            let effective_max = self.effective_max_concurrency().max(2);
            let (next_task_id, failed_dep_blocks) = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let is_control_plane_role = |r: ha_types::ConsoleAgentRole| {
                    matches!(r, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit)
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
                                        ha_types::ConsoleAgentRole::from_agent_key(
                                            ha_operators::fsm::effective_runtime_slot(t),
                                        ),
                                    )
                            })
                            .unwrap_or(false)
                    })
                    .count();
                let at_worker_cap = worker_active_count >= effective_max;
                if st.queue.is_empty() {
                    (None, Vec::new())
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
                    let mut best: Option<(usize, usize)> = None; // (queue_idx, bottleneck_score)
                    for (idx, tid) in st.queue.iter().enumerate() {
                        let Some(snap) = st.tasks.get(tid) else {
                            continue;
                        };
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
                        // Strict Single-Runtime Law: CEO, Project Explicit, and Memory agents MUST
                        // run at most 1 active runtime at a time (FIFO serialized). ONLY Implicit
                        // orchestration agents (`:implicit`) may run concurrent runtimes.
                        // Use `effective_runtime_slot` (`agent_key` first) so a running `:implicit`
                        // worker whose `current_owner` was handed back to `:explicit` NEVER steals
                        // the `:explicit` Single-Runtime slot and deadlocks other `:explicit` tasks.
                        let eff_holder = ha_operators::fsm::effective_runtime_slot(snap);
                        let eff_role = ha_types::ConsoleAgentRole::from_agent_key(eff_holder);
                        let is_independent_subagent = snap.subagent_role.is_some();
                        let is_control_plane =
                            is_control_plane_role(eff_role) && !is_independent_subagent;
                        if at_worker_cap && !is_control_plane {
                            continue;
                        }
                        let allows_concurrent =
                            matches!(eff_role, ha_types::ConsoleAgentRole::Implicit)
                                || is_independent_subagent;
                        if !allows_concurrent {
                            let same_agent_busy = st.active.iter().any(|aid| {
                                st.tasks
                                    .get(aid)
                                    .map(|at| {
                                        ha_operators::fsm::effective_runtime_slot(at)
                                            == eff_holder
                                    })
                                    .unwrap_or(false)
                            });
                            if same_agent_busy {
                                continue;
                            }
                        }
                        // Global-only concurrency policy: as long as total global busy workers are
                        // below `effective_max`, a single project is NOT individually capped and may
                        // scale freely up to the global concurrency limit.
                        let _ = snap.project_id.as_deref();
                        let base_score = ha_operators::dag_sched_op::bottleneck_score(tid, &st.tasks);
                        let is_direct_user_input = snap.creator_id.as_deref() == Some("user");
                        let priority_bonus = ha_operators::fsm::resolve_explicit_queue_priority_bonus(
                            is_control_plane,
                            is_direct_user_input,
                        );
                        let score = base_score.saturating_add(priority_bonus);
                        if best.map(|(_, s)| score > s).unwrap_or(true) {
                            best = Some((idx, score));
                        }
                    }
                    let picked = best.and_then(|(i, _)| {
                        let tid = st.queue.remove(i)?;
                        st.active.insert(tid.clone());
                        Some(tid)
                    });
                    (picked, failed_dep_blocks)
                }
            };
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
                self.bump_tasks_version();
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": blocked_tid, "status": "failed", "reason": "upstream_dependency_failed" }),
                );
                self.notify_dag_reevaluation(&blocked_tid, "upstream_dep_failed");
            }
            let Some(tid) = next_task_id else { break };
            let done_notify = Arc::new(Notify::new());
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.done_notifies
                    .insert(tid.clone(), Arc::clone(&done_notify));
            }
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                let guard = ActiveTaskGuard {
                    rt: Arc::clone(&rt),
                    task_id: tid.clone(),
                    done: done_notify,
                };
                rt.run_task(&tid).await;
                drop(guard);
                rt.notify_dag_reevaluation(&tid, "task_completed");
                let _ = rt.inspect_task_anomalies();
                rt.drain_queue();
            });
        }
    }
}
