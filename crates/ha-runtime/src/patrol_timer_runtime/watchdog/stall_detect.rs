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

    pub fn detect_stalled_active_tasks(self: &Arc<Self>, stall_threshold_secs: u64) -> Vec<String> {
        self.detect_stalled_active_tasks_at(stall_threshold_secs, chrono::Utc::now())
    }

    /// Deterministic real-progress stall detector powered by `S7ActiveStallSweepPlan`.
    pub fn detect_stalled_active_tasks_at(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let pre_candidates = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut wait_tids: std::collections::HashSet<&str> = st
                .pending_timers
                .values()
                .filter_map(|tmr| tmr.task_id.as_deref())
                .collect();
            for job in st.managed_exec_jobs.values() {
                if job.status == ha_types::ManagedExecStatus::Running || !job.delivered {
                    wait_tids.insert(job.task_id.as_str());
                }
            }
            select_running_stall_pre_candidates(&st.tasks, &st.active, &wait_tids)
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

        // Explicit diagnostic only: return the detected task ids without
        // journaling `task.stalled`, aborting, re-enqueuing, or waking anyone.
        restart_plans
            .into_iter()
            .map(|plan| plan.task_id)
            .collect()
    }

}
