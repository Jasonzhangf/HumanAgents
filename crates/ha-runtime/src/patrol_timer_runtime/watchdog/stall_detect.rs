use std::sync::Arc;
use super::*;
use ha_operators::subjects::s7_stall_deadlock_plan::{
    finalize_stall_progress_fold, fold_stall_progress_entry, plan_stall_inspection_report,
    s7_active_stall_sweep_plan, select_running_stall_pre_candidates, ActiveStallSweepContext,
    ActiveStallSweepRequest, RealProgressEvidence, StallInspectionReportInput,
    StallJournalProgressFold, StallProbeSample, DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

impl KernelRuntime {
    /// Replays durable journal progress via `s7_stall_deadlock_plan` streaming fold.
    fn last_real_progress_timestamp(
        &self,
        tid: &str,
        fallback_created_at: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<RealProgressEvidence> {
        let folded = self.store.replay_fold(
            &self.store.journal_path(tid),
            StallJournalProgressFold::default(),
            |st, entry| fold_stall_progress_entry(st, &entry, now),
        );
        finalize_stall_progress_fold(folded, fallback_created_at)
    }

    /// One-click callchain stall inspection dispatcher delegated to pure report planner.
    pub fn dispatch_stall_inspection(
        self: &Arc<Self>,
        task_id: &str,
        target_mode: &str,
    ) -> Result<Value, ha_types::KernelError> {
        let Some(projected) = self.get_task(task_id) else {
            return Err(ha_types::KernelError::Invalid(format!("未找到任务 {task_id}")));
        };
        let now = chrono::Utc::now();
        let (last_activity_at, diag_opt) = self.compute_callchain_activity_and_stall_at(
            &projected.snapshot,
            projected.waiting_on_timer || projected.waiting_on_managed_exec,
            crate::DEFAULT_STALL_SUSPECT_SECS,
            now,
        );
        let diag = match diag_opt {
            Some(d) => d,
            None => {
                let (_, on_demand) =
                    self.compute_callchain_activity_and_stall_at(&projected.snapshot, false, 0, now);
                on_demand.ok_or_else(|| {
                    ha_types::KernelError::Invalid(format!(
                        "任务 {task_id} 当前不在运行/排队态（状态：{:?}），无需派发卡滞检查。",
                        projected.snapshot.status
                    ))
                })?
            }
        };

        let tail_entries = self
            .store
            .replay_tail(&self.store.journal_path(&diag.stalled_task_id), 6, 32 * 1024);
        let plan = plan_stall_inspection_report(
            &StallInspectionReportInput {
                task_id,
                task_title: &projected.snapshot.title,
                target_mode,
                stalled_task_id: &diag.stalled_task_id,
                stalled_title: &diag.stalled_title,
                stalled_agent_key: &diag.stalled_agent_key,
                stalled_status: &diag.stalled_status,
                stalled_since: &diag.stalled_since,
                stalled_idle_secs: diag.stalled_idle_secs,
                stuck_step: &diag.stuck_step,
                call_chain_path: &diag.call_chain_path,
                explicit_target: &diag.explicit_target,
                superior_target: &diag.superior_target,
                tail_entries: &tail_entries,
            },
            &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
        );

        if let Err(err) = self.send_agent_comm(
            "stall-inspector",
            &plan.target_agent,
            &plan.subject,
            &plan.body,
        ) {
            eprintln!(
                "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                plan.target_agent
            );
        }
        self.store.append(
            &self.store.journal_path(task_id),
            "task.stall_inspection_dispatched",
            plan.journal_event_data,
        )?;
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": task_id,
                "stallInspectionDispatchedTo": plan.target_agent,
            }),
        );

        Ok(json!({
            "ok": true,
            "taskId": task_id,
            "targetMode": plan.mode,
            "targetAgentKey": plan.target_agent,
            "lastActivityAt": last_activity_at,
            "diagnosis": diag,
        }))
    }


    /// Deterministic real-progress stall detector powered by `S7ActiveStallSweepPlan`.
    pub fn detect_stalled_active_tasks_at(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let pre_candidates = {
            let sched = self.read_scheduler();
            let exec = self.read_exec_pool();
            let mut wait_tids: std::collections::HashSet<&str> = exec
                .pending_timers
                .values()
                .filter_map(|tmr| tmr.task_id.as_deref())
                .collect();
            for job in exec.managed_exec_jobs.values() {
                if Self::is_managed_exec_pending(job) {
                    wait_tids.insert(job.task_id.as_str());
                }
            }
            select_running_stall_pre_candidates(&sched.tasks, &sched.active, &wait_tids)
        };

        let samples: Vec<StallProbeSample> = pre_candidates
            .into_iter()
            .map(|cand| {
                let has_inflight_delegations = self.has_inflight_delegations(&cand.task_id);
                let callchain_stalled_leaf_is_self = if has_inflight_delegations && cand.in_active {
                    self.get_task(&cand.task_id)
                        .is_some_and(|proj_snap| {
                            let (_, diag_opt) = self.compute_callchain_activity_and_stall_at(
                                &proj_snap.snapshot,
                                proj_snap.waiting_on_timer || proj_snap.waiting_on_managed_exec,
                                stall_threshold_secs,
                                now,
                            );
                            diag_opt
                                .as_ref()
                                .is_some_and(|d| d.stalled_task_id == cand.task_id)
                        })
                } else {
                    false
                };
                let progress =
                    self.last_real_progress_timestamp(&cand.task_id, &cand.created_at, now);
                StallProbeSample {
                    task_id: cand.task_id,
                    in_active: cand.in_active,
                    has_inflight_delegations,
                    callchain_stalled_leaf_is_self,
                    progress,
                }
            })
            .collect();

        let restart_plans = s7_active_stall_sweep_plan()
            .run(
                &ActiveStallSweepContext { samples: &samples },
                ActiveStallSweepRequest {
                    now_epoch_secs: now.timestamp(),
                    stall_threshold_secs,
                },
            )
            .unwrap_or_default();

        // Explicit diagnostic only: emit deduplicated read-only `task.stalled` SSE
        // notifications without journaling `task.stalled`, aborting, re-enqueuing, or waking.
        let stalled_ids: Vec<String> = restart_plans
            .into_iter()
            .map(|plan| plan.task_id)
            .collect();
        self.broadcast_stalled_tasks_deduped(&stalled_ids, stall_threshold_secs);
        stalled_ids
    }

    /// Broadcasts read-only `task.stalled` SSE notifications deduplicated per
    /// `(task_id, owner_epoch)` so UI can show a stalled banner without spamming.
    pub(crate) fn broadcast_stalled_tasks_deduped(
        &self,
        stalled_task_ids: &[String],
        stall_threshold_secs: u64,
    ) -> Vec<String> {
        if stalled_task_ids.is_empty() {
            return Vec::new();
        }
        let to_emit: Vec<(String, u64)> = {
            let sched = self.read_scheduler();
            let mut patrol = self.write_patrol();
            let mut out = Vec::new();
            for tid in stalled_task_ids {
                let owner_epoch = sched.tasks.get(tid).map(|s| s.owner_epoch).unwrap_or(0);
                let marker = format!("stalled-diag:{tid}:{owner_epoch}");
                if patrol
                    .patrol_woken_parents
                    .insert(marker, "notified".to_string())
                    .is_none()
                {
                    out.push((tid.clone(), owner_epoch));
                }
            }
            out
        };
        let mut emitted = Vec::with_capacity(to_emit.len());
        for (tid, owner_epoch) in to_emit {
            self.broadcast_update(
                "task.stalled",
                json!({
                    "taskId": tid,
                    "ownerEpoch": owner_epoch,
                    "stallThresholdSecs": stall_threshold_secs,
                    "message": format!("任务已持续 {stall_threshold_secs} 秒无新事件（仅观测提醒，框架不强杀）"),
                }),
            );
            emitted.push(tid);
        }
        emitted
    }

}

#[cfg(test)]
mod stall_diag_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{agent_key_for_project, ConsoleAgentRole};
    use std::path::PathBuf;

    #[test]
    fn broadcast_stalled_tasks_deduplicates_per_task_and_owner_epoch() {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = base.join(format!("stall_diag_ut_{}", uuid::Uuid::new_v4().simple()));
        let ws = dir.join("ws");
        ha_store::ensure_dir_exists(&ws).expect("create ws");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created_ws = rt.create_workspace_with_machine("STALL", ws.to_str().unwrap(), None, None);
        let proj_id = created_ws.projects[0].id.clone();
        let explicit = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "Stall diag".into(),
                    directive: "work".into(),
                    agent_key: Some(explicit.clone()),
                    project_id: Some(proj_id),
                    workspace_cwd: Some(ws.to_str().unwrap().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task")
            .snapshot;
        let tid = task.task_id;
        let mut rx = rt.subscribe_events();

        // First tick emits once.
        assert_eq!(rt.broadcast_stalled_tasks_deduped(std::slice::from_ref(&tid), 300), vec![tid.clone()]);
        // Repeated tick with same owner_epoch is deduplicated.
        assert!(rt.broadcast_stalled_tasks_deduped(std::slice::from_ref(&tid), 300).is_empty());

        // Bumping owner_epoch emits again.
        {
            let mut st = rt.write_scheduler();
            Arc::make_mut(st.tasks.get_mut(&tid).expect("cached")).owner_epoch += 1;
        }
        assert_eq!(rt.broadcast_stalled_tasks_deduped(std::slice::from_ref(&tid), 300), vec![tid.clone()]);

        let mut stalled_events = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if frame.kind == "task.stalled" {
                let payload: Value = serde_json::from_slice(&frame.json_bytes).expect("json");
                stalled_events.push(payload["data"].clone());
            }
        }
        assert_eq!(stalled_events.len(), 2);
        assert_eq!(stalled_events[0]["taskId"], tid);
        assert_eq!(stalled_events[0]["ownerEpoch"], task.owner_epoch);
        assert_eq!(stalled_events[1]["ownerEpoch"], task.owner_epoch + 1);
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup");
    }
}
