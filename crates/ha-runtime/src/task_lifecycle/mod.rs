//! Owns task admission, queue draining, and active execution resource cleanup.
//! `create`, `queries`, and `transitions` provide lifecycle operations around `drain_queue`.
//! Schedules execution into `turn_loop`; domain transitions and journal persistence
//! remain with `ha-operators` and `ha-store`.
use super::*;

mod create;
mod queries;
mod transitions;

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
            let requeued = if st.pending_requeue.remove(&self.task_id) {
                if !st.queue.iter().any(|id| id == &self.task_id) {
                    st.queue.push_back(self.task_id.clone());
                }
                true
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
                    st.tasks.get(aid).and_then(|t| t.agent_key.as_deref()) == Some(ak.as_str())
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
                                    && t.agent_key
                                        .as_deref()
                                        .map(|ak| {
                                            !is_control_plane_role(
                                                ha_types::ConsoleAgentRole::from_agent_key(ak),
                                            )
                                        })
                                        .unwrap_or(true)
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
                        // If a queued Executing task has `agent_key = :implicit` and no pending
                        // approval, treat it as an Implicit executor even if a stale approval
                        // handoff left `current_owner = :explicit`.
                        let is_resumed_implicit_exec = snap.stage != Some(TaskStage::Closed)
                            && snap.pending_approval.is_none()
                            && snap
                                .agent_key
                                .as_deref()
                                .map(|ak| {
                                    ha_types::ConsoleAgentRole::from_agent_key(ak)
                                        == ha_types::ConsoleAgentRole::Implicit
                                })
                                .unwrap_or(false);
                        let eff_holder = if is_resumed_implicit_exec {
                            snap.agent_key
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                        } else {
                            snap.current_owner
                                .as_deref()
                                .filter(|o| !o.trim().is_empty() && *o != "user")
                                .or(snap.agent_key.as_deref())
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                        };
                        let eff_role = ha_types::ConsoleAgentRole::from_agent_key(eff_holder);
                        let is_control_plane = is_control_plane_role(eff_role);
                        if at_worker_cap && !is_control_plane {
                            continue;
                        }
                        if !matches!(eff_role, ha_types::ConsoleAgentRole::Implicit) {
                            let same_agent_busy = st.active.iter().any(|aid| {
                                st.tasks
                                    .get(aid)
                                    .map(|at| at.agent_key.as_deref() == Some(eff_holder))
                                    .unwrap_or(false)
                            });
                            if same_agent_busy {
                                continue;
                            }
                        }
                        if let Some(pid) = snap.project_id.as_deref() {
                            // Separate the 8-slot Implicit Main Session cap (`subagent_role.is_none()`)
                            // from parallel Sub-Agent execution (`subagent_role.is_some()`):
                            // an Implicit Agent holds at most 8 live main orchestration sessions per
                            // project, while each session may freely fan out concurrent Sub-Agents!
                            if eff_role == ha_types::ConsoleAgentRole::Implicit
                                && snap.subagent_role.is_none()
                            {
                                let implicit_main_busy = st
                                    .active
                                    .iter()
                                    .filter(|aid| {
                                        st.tasks
                                            .get(*aid)
                                            .map(|t| {
                                                t.project_id.as_deref() == Some(pid)
                                                    && t.subagent_role.is_none()
                                                    && t.agent_key.as_deref().map(
                                                        ha_types::ConsoleAgentRole::from_agent_key,
                                                    ) == Some(
                                                        ha_types::ConsoleAgentRole::Implicit,
                                                    )
                                            })
                                            .unwrap_or(false)
                                    })
                                    .count();
                                if implicit_main_busy
                                    >= Self::MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT
                                {
                                    continue;
                                }
                            } else if snap.subagent_role.is_some() {
                                let proj_cfg = st
                                    .project_overrides
                                    .get(pid)
                                    .or_else(|| self.config.project_concurrency.get(pid));
                                let high_c = proj_cfg
                                    .map(|c| c.high_concurrency)
                                    .unwrap_or(self.config.default_project_high_concurrency);
                                let max_c = proj_cfg
                                    .map(|c| c.max_concurrency)
                                    .unwrap_or(self.config.default_project_max_concurrency)
                                    .clamp(1, self.config.max_concurrent_tasks);
                                let proj_limit = if high_c { max_c } else { 1 };
                                let proj_sub_busy = st
                                    .active
                                    .iter()
                                    .filter(|aid| {
                                        st.tasks
                                            .get(*aid)
                                            .map(|t| {
                                                t.project_id.as_deref() == Some(pid)
                                                    && t.subagent_role.is_some()
                                            })
                                            .unwrap_or(false)
                                    })
                                    .count();
                                if proj_sub_busy >= proj_limit {
                                    continue;
                                }
                            }
                        }
                        let base_score = ha_operators::dag_sched_op::bottleneck_score(tid, &st.tasks);
                        let score = if is_control_plane {
                            base_score.saturating_add(100_000)
                        } else {
                            base_score
                        };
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
            for (blocked_tid, failed_deps, owner) in failed_dep_blocks {
                let reason = format!(
                    "上游依赖任务已失败或停止（{}），当前下游任务自动阻塞待派发者决定重试、跳过或关闭",
                    failed_deps.join(", ")
                );
                let _ = self.escalate_task_blocked(
                    &blocked_tid,
                    ha_types::ApprovalKind::Feedback,
                    &reason,
                    &owner,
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
