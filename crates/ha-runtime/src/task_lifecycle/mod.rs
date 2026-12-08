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
        // One state entry: the owner releases the run slot, consumes the deferred requeue intent and
        // re-arms the queue entry when the task may still run. No task field is written here.
        let report = self.rt.release_task_claim(&self.task_id, &self.done);
        let requeued = report.requeued;
        let needs_notify = report.done_notify.is_none();
        report.signal();
        let idle_agent_with_queue = {
            let (agent_key_opt, still_active_snapshot, all_tasks, user_facing_queued) = {
                let st = self.rt.read_state();
                let agent_key = st.snapshot(&self.task_id).and_then(|t| t.agent_key.clone());
                let active = st.active().clone();
                let tasks = st.tasks().clone();
                drop(st);
                let queued = self.rt.read_task_or_config().queued_prompts.clone();
                (agent_key, active, tasks, queued)
            };
            let idle_agent = if let Some(ak) = agent_key_opt {
                let role = ha_types::ConsoleAgentRole::from_agent_key(&ak);
                let is_user_facing = matches!(
                    role,
                    ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                );
                let still_active = still_active_snapshot.iter().any(|aid| {
                    all_tasks.get(aid).and_then(|t| t.agent_key.as_deref()) == Some(ak.as_str())
                });
                let has_queued = user_facing_queued.iter().any(|q| q.agent_key == ak);
                if is_user_facing && !still_active && has_queued && !requeued {
                    Some(ak)
                } else {
                    None
                }
            } else {
                None
            };
            idle_agent
        };
        if needs_notify {
            self.done.notify_waiters();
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
    /// DAG `depends_on` + `writeScope` mutex + bottleneck-first two-level concurrency scheduler.
    pub(crate) fn drain_queue(self: &Arc<Self>) {
        if self.read_task_or_config()
            .startup_inference_gate
            .paused
        {
            return;
        }
        loop {
            // Minimum worker concurrency floor is ALWAYS 2 (never 0 or 1), so nodes never deadlock.
            let effective_max = self.effective_max_concurrency().max(2);
            let (next_task, failed_dep_blocks) = self.claim_next_queued(|tasks, active, queue| {
                let is_control_plane_role = |r: ha_types::ConsoleAgentRole| {
                    matches!(r, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit)
                };
                // Control-plane orchestrators (CEO & Project Explicit) NEVER count toward worker
                // concurrency caps and NEVER queue behind workers. Only count genuinely BUSY
                // (`TaskStatus::Running`) non-control-plane tasks (never idle/waiting/blocked).
                let worker_active_count = active
                    .iter()
                    .filter(|aid| {
                        tasks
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
                if queue.is_empty() {
                    (None, Vec::new())
                } else {
                    let active_scopes: Vec<(Option<String>, Vec<String>)> = active
                        .iter()
                        .filter_map(|aid| {
                            tasks
                                .get(aid)
                                .map(|t| (t.workspace_cwd.clone(), t.write_scope.clone()))
                        })
                        .collect();
                    let mut failed_dep_blocks: Vec<(String, Vec<String>, String)> = Vec::new();
                    let mut best: Option<(usize, usize)> = None; // (queue_idx, bottleneck_score)
                    for (idx, tid) in queue.iter().enumerate() {
                        let Some(snap) = tasks.get(tid) else {
                            continue;
                        };
                        let failed_deps: Vec<String> = snap
                            .depends_on
                            .iter()
                            .filter(|dep_id| {
                                tasks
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
                            tasks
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
                            let same_agent_busy = active.iter().any(|aid| {
                                tasks
                                    .get(aid)
                                    .map(|at| at.agent_key.as_deref() == Some(eff_holder))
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
                        let base_score = ha_operators::dag_sched_op::bottleneck_score(tid, tasks);
                        let score = if is_control_plane {
                            base_score.saturating_add(100_000)
                        } else {
                            base_score
                        };
                        if best.map(|(_, s)| score > s).unwrap_or(true) {
                            best = Some((idx, score));
                        }
                    }
                    let picked = best.map(|(i, _)| i);
                    (picked, failed_dep_blocks)
                }
            });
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
            let Some((tid, abort_rx, done_notify)) = next_task else { break };
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                let guard = ActiveTaskGuard {
                    rt: Arc::clone(&rt),
                    task_id: tid.clone(),
                    done: done_notify,
                };
                rt.run_task(&tid, abort_rx).await;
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

    #[tokio::test]
    async fn stop_claimed_task_before_first_poll_does_not_start() {
        let dir = std::env::temp_dir().join(format!("ha-claim-stop-{}", uuid::Uuid::new_v4()));
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created = rt.create_task(
            TaskCreateInput {
                title: "cancel before poll".into(),
                directive: "must not run".into(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        ).unwrap();
        let tid = &created.snapshot.task_id;
        assert!(rt.read_state().is_active(tid));
        assert!(rt.read_state().done_notify(tid).is_some());

        let stopped = rt.stop_task(tid, "test stop before poll").await.unwrap();
        assert!(stopped.snapshot.checkpoint.is_some());
        assert_eq!(stopped.snapshot.status, TaskStatus::Stopped);
        assert!(!rt.read_state().is_active(tid));
        assert!(!rt.read_state().is_queued(tid));
        assert!(rt.read_state().done_notify(tid).is_none());
        assert!(!rt.store.replay(&rt.store.journal_path(tid)).iter().any(|event| event.kind == "task.started"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
