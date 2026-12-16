use super::*;
use ha_operators::subjects::s7_stall_deadlock_plan::{
    evaluate_swarm_root_leader_deadlock, finalize_stall_progress_fold, fold_stall_progress_entry,
    format_coalesced_hub_notices, plan_explicit_hub_lifecycle_wake, plan_stall_inspection_report,
    s7_active_stall_sweep_plan, s7_zombie_and_swarm_deadlock_plan,
    select_running_stall_pre_candidates, ActiveStallSweepContext, ActiveStallSweepRequest,
    RealProgressEvidence, StallInspectionReportInput, StallJournalProgressFold, StallProbeSample,
    ZombieDeadlockContext, ZombieDeadlockPlanRequest, DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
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
            projected.waiting_on_timer,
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

        let _ = self.send_agent_comm("stall-inspector", &plan.target_agent, &plan.subject, &plan.body);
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
            let timer_tids: std::collections::HashSet<&str> = st
                .pending_timers
                .values()
                .filter_map(|tmr| tmr.task_id.as_deref())
                .collect();
            select_running_stall_pre_candidates(&st.tasks, &st.active, &timer_tids)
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
                                proj_snap.waiting_on_timer,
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

        let mut alerted = Vec::new();
        for plan in restart_plans {
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let still_running = st.tasks.get(&plan.task_id).is_some_and(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::Running
                });
                if !still_running || st.patrol_woken_parents.contains_key(&plan.inflight_key) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(plan.inflight_key.clone(), "journal_pending".into());
            }

            let upd = BTreeMap::from([
                ("reason".into(), Value::String("no_effective_progress".into())),
                ("progressEvidence".into(), Value::String(plan.evidence_key)),
                ("idleSecs".into(), Value::from(plan.idle_secs)),
                ("restartRequested".into(), Value::Bool(true)),
            ]);
            if let Err(error) =
                self.store
                    .append(&self.store.journal_path(&plan.task_id), "task.stalled", upd)
            {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .remove(&plan.inflight_key);
                eprintln!(
                    "ERROR: could not persist task.stalled for {}; runtime was left untouched: {error}",
                    plan.task_id
                );
                continue;
            }

            let (was_active, hung_abort_tx) = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.patrol_woken_parents.remove(&plan.inflight_key);
                let active_now = st.active.contains(&plan.task_id);
                if active_now {
                    st.pending_requeue.insert(plan.task_id.clone());
                }
                (active_now, st.abort_txs.remove(&plan.task_id))
            };
            if let Some(tx) = hung_abort_tx {
                let _ = tx.send(true);
            }
            if !was_active {
                if let Err(err) = self.enqueue(&plan.task_id) {
                    eprintln!(
                        "[ha-runtime][watchdog] failed to re-enqueue stalled active task {}: {err}",
                        plan.task_id
                    );
                }
            }
            self.broadcast_update(
                "task.stalled",
                json!({
                    "taskId": plan.task_id,
                    "idleSecs": plan.idle_secs,
                    "restartRequested": true,
                }),
            );
            alerted.push(plan.task_id);
        }
        alerted
    }

    fn wake_explicit_hub_for_lifecycle(
        self: &Arc<Self>,
        hub_agent: &str,
        project_id: Option<&str>,
        notice: &str,
    ) {
        let wake_plan = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let queue_vec: Vec<String> = st.queue.iter().cloned().collect();
            plan_explicit_hub_lifecycle_wake(
                hub_agent,
                project_id,
                notice,
                &st.tasks,
                &st.active,
                &queue_vec,
                &Self::is_shared_main_session_task,
                &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
            )
        };
        if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: wake_plan.canonical_hub.clone(),
            project_id: project_id.map(ToString::to_string),
            category: ha_types::InboxCategory::Watchdog,
            priority: ha_types::InboxPriority::P2,
            title: "[生命周期守护提醒]".into(),
            summary: wake_plan.inbox_summary,
            source: "framework-monitor".into(),
            dedupe_key: Some(wake_plan.inbox_dedupe_key),
            ref_task_id: None,
            ref_ticket_id: None,
        }) {
            eprintln!(
                "[ha-runtime][watchdog] failed to enqueue lifecycle watchdog inbox for {}: {err}",
                wake_plan.canonical_hub
            );
        }
        let Some(idle_main) = wake_plan.idle_main_wake else {
            return;
        };
        if idle_main.needs_reopen {
            if let Err(err) = self.store.append(
                &self.store.journal_path(&idle_main.task_id),
                "task.reopened",
                BTreeMap::from([("reason".into(), Value::String("framework_watchdog".into()))]),
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.reopened for {} during lifecycle wake: {err}",
                    idle_main.task_id
                );
                return;
            }
        }
        if let Err(err) = self.record_task_input(
            &idle_main.task_id,
            &idle_main.input_text,
            "framework_watchdog",
            None,
            &[],
            false,
        ) {
            eprintln!(
                "[ha-runtime][watchdog] failed to record task input for {} during lifecycle wake: {err}",
                idle_main.task_id
            );
            return;
        }
        if let Err(err) = self.store.append(
            &self.store.journal_path(&idle_main.task_id),
            "task.updated",
            BTreeMap::from([
                ("stage".into(), Value::String("executing".into())),
                ("progressNote".into(), Value::String("框架生命周期守护唤醒责任人".into())),
            ]),
        ) {
            eprintln!(
                "[ha-runtime][watchdog] failed to append task.updated for {} during lifecycle wake: {err}",
                idle_main.task_id
            );
            return;
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&idle_main.task_id) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(idle_main.task_id.clone(), rebuilt);
        }
        if let Err(err) = self.enqueue(&idle_main.task_id) {
            eprintln!(
                "[ha-runtime][watchdog] failed to enqueue idle main task {} during lifecycle wake: {err}",
                idle_main.task_id
            );
        }
    }

    pub fn detect_zombie_lifecycle_tasks(self: &Arc<Self>, threshold_secs: u64) -> Vec<String> {
        self.detect_zombie_lifecycle_tasks_at(threshold_secs, chrono::Utc::now())
    }

    /// Full-lifecycle zombie watchdog powered by single-pass `S7ZombieAndSwarmDeadlockPlan`.
    pub fn detect_zombie_lifecycle_tasks_at(
        self: &Arc<Self>,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let gate_paused = self.get_startup_inference_gate().paused;
        if gate_paused {
            return Vec::new();
        }
        let plan_out = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let queue_vec: Vec<String> = st.queue.iter().cloned().collect();
            let resolve_hub = |snap: &TaskSnapshot| self.resolve_registered_explicit_hub(snap);
            let ctx = ZombieDeadlockContext {
                tasks: &st.tasks,
                active: &st.active,
                queue: &queue_vec,
                patrol_woken_parents: &st.patrol_woken_parents,
                startup_gate_paused: gate_paused,
                resolve_explicit_hub: &resolve_hub,
                policy: &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
            };
            let res = s7_zombie_and_swarm_deadlock_plan()
                .run(
                    &ctx,
                    ZombieDeadlockPlanRequest {
                        now_epoch_secs: now.timestamp(),
                        zombie_threshold_secs: threshold_secs,
                        swarm_leader_min_idle_secs: 0,
                    },
                )
                .unwrap_or_default();
            res
        };

        let mut recovered = Vec::new();
        let mut coalesced_hub_notices: BTreeMap<String, (Option<String>, Vec<String>)> =
            BTreeMap::new();

        for cf in plan_out.converge_failed {
            let fail_data = BTreeMap::from([
                ("code".into(), Value::String("coordination_timeout".into())),
                ("message".into(), Value::String(cf.reason.clone())),
                ("reason".into(), Value::String(cf.reason.clone())),
            ]);
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(&cf.task_id), "task.failed", fail_data)
            {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.failed for {} during zombie convergence: {err}",
                    cf.task_id
                );
                continue;
            }
            let rebuilt = self.store.rebuild_task_snapshot(&cf.task_id);
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if let Some(rb) = rebuilt {
                    st.tasks.insert(cf.task_id.clone(), rb);
                }
                st.patrol_woken_parents.remove(&cf.retry_key);
            }
            let _ = self.send_agent_comm(
                "framework-monitor",
                &cf.base_owner,
                "内部协调超时已自动收敛",
                &cf.reason,
            );
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": cf.task_id, "status": "failed", "reason": "coordination_timeout" }),
            );
            recovered.push(cf.task_id);
        }

        for bw in plan_out.blocked_wakes {
            let snap_opt = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.patrol_woken_parents.insert(bw.retry_key, bw.retry_value);
                st.tasks.get(&bw.task_id).cloned()
            };
            let _ = self.send_agent_comm(
                "framework-monitor",
                &bw.wake_target,
                "待裁决任务超时唤醒",
                &bw.notice,
            );
            if let Some(snap) = snap_opt {
                let _ = self.wake_manager_for_approval_triage(
                    &snap,
                    &bw.wake_target,
                    "framework-monitor",
                    &bw.notice,
                    "",
                );
            }
            recovered.push(bw.task_id);
        }

        for pw in plan_out.alive_parent_review_wakes {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&pw.dedup_key) {
                    continue;
                }
                st.patrol_woken_parents.insert(pw.dedup_key, "woken".into());
            }
            let woke_parent = matches!(
                self.wake_task_with_input_with_source(
                    &pw.parent_task_id,
                    &pw.notice,
                    "watchdog_zombie_ready_for_review",
                    Some(&pw.progress),
                    "framework_watchdog",
                ),
                Ok(true)
            );
            if !woke_parent {
                let _ = self.send_agent_comm(
                    "framework-monitor",
                    &pw.fallback_hub,
                    "孤儿待验收子任务收口提醒",
                    &pw.notice,
                );
                coalesced_hub_notices
                    .entry(pw.fallback_hub)
                    .or_insert_with(|| (pw.project_id, Vec::new()))
                    .1
                    .push(pw.notice);
            }
            recovered.push(pw.child_task_id);
        }

        for hn in plan_out.hub_notices {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&hn.dedup_key) {
                    continue;
                }
                st.patrol_woken_parents.insert(hn.dedup_key, "woken".into());
            }
            let _ = self.send_agent_comm(
                "framework-monitor",
                &hn.hub_agent,
                hn.comm_subject,
                &hn.notice,
            );
            coalesced_hub_notices
                .entry(hn.hub_agent)
                .or_insert_with(|| (hn.project_id, Vec::new()))
                .1
                .push(hn.notice);
            recovered.push(hn.task_id);
        }

        for tid in plan_out.re_enqueue_task_ids {
            match self.enqueue(&tid) {
                Ok(_) => recovered.push(tid),
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][watchdog] failed to re-enqueue task {tid} during zombie lifecycle recovery: {err}"
                    );
                }
            }
        }

        for (hub, (proj_id, notices)) in coalesced_hub_notices {
            if let Some(merged) = format_coalesced_hub_notices(notices) {
                self.wake_explicit_hub_for_lifecycle(&hub, proj_id.as_deref(), &merged);
            }
        }
        if !recovered.is_empty() {
            self.persist_watchdog_woken_state();
        }
        for tid in self.check_and_unstick_swarm_board_deadlocks_with_threshold(60) {
            if !recovered.contains(&tid) {
                recovered.push(tid);
            }
        }
        recovered
    }

    pub(crate) fn check_and_unstick_swarm_board_deadlocks_with_threshold(
        self: &Arc<Self>,
        min_idle_secs: u64,
    ) -> Vec<String> {
        let now = chrono::Utc::now();
        let (candidates, active_set, queue_list, woken_snapshot) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let list: Vec<TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .cloned()
                .collect();
            (
                list,
                st.active.clone(),
                st.queue.iter().cloned().collect::<Vec<_>>(),
                st.patrol_woken_parents.clone(),
            )
        };
        let queue_set: std::collections::HashSet<&str> =
            queue_list.iter().map(String::as_str).collect();

        let mut woken = Vec::new();
        for snap in &candidates {
            if active_set.contains(&snap.task_id) || queue_set.contains(snap.task_id.as_str()) {
                continue;
            }
            let Ok(updated_dt) = chrono::DateTime::parse_from_rfc3339(&snap.updated_at) else {
                continue;
            };
            if now
                .signed_duration_since(updated_dt.with_timezone(&chrono::Utc))
                .num_seconds()
                < min_idle_secs as i64
            {
                continue;
            }

            let root_id = self.resolve_swarm_root_task_id(&snap.task_id);
            let board_path = self.swarm_board_path(&root_id);

            let (fresh_snap, live_active_or_queued) = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                let cur = st.tasks.get(&snap.task_id).cloned();
                let busy = st.active.contains(&snap.task_id)
                    || st.queue.iter().any(|id| id == &snap.task_id);
                (cur, busy)
            };
            let archived_or_closed = fresh_snap
                .as_ref()
                .is_some_and(|s| s.archived || s.stage == Some(TaskStage::Closed));
            let status_eligible = fresh_snap.as_ref().is_some_and(|s| {
                matches!(
                    s.status,
                    TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::Stopped
                )
            });
            let board_exists = board_path.exists();
            let unseen = if let Some(ref fresh) = fresh_snap.as_ref().filter(|_| {
                !live_active_or_queued && !archived_or_closed && status_eligible && board_exists
            }) {
                self.unseen_matching_board_messages(&root_id, fresh, fresh.last_board_seq.unwrap_or(0))
            } else {
                Vec::new()
            };
            if ha_operators::subjects::s7_watchdog_repair_plan::evaluate_board_monitor_wake_gate(
                ha_operators::subjects::s7_watchdog_repair_plan::BoardMonitorWakeGateFacts {
                    live_snapshot_present: fresh_snap.is_some(),
                    active_or_queued: live_active_or_queued,
                    archived_or_closed,
                    status_eligible,
                    board_file_exists: board_exists,
                    has_unseen_matching: !unseen.is_empty(),
                },
            ) == ha_operators::subjects::s7_watchdog_repair_plan::BoardMonitorWakeGateDecision::WakeMonitor
            {
                if let Some(last) = unseen.last() {
                    let ev_id = format!("board-monitor:{root_id}:{}:{}", last.seq, snap.task_id);
                    let digest = Self::format_board_entries_digest(&unseen);
                    if let Ok(true) = self.wake_task_with_correlated_input(
                        &snap.task_id,
                        &digest,
                        "swarm_board_monitor_catchup",
                        Some("Swarm 监测补发未读 @提及"),
                        "swarm_board",
                        Some(&ev_id),
                    ) {
                        if let Err(err) = self.record_task_board_cursor(&snap.task_id, last.seq) {
                            eprintln!("[swarm-monitor] record cursor {}: {err}", snap.task_id);
                        }
                        woken.push(snap.task_id.clone());
                        continue;
                    }
                }
            }

            if let Some(leader_plan) = evaluate_swarm_root_leader_deadlock(
                snap,
                &root_id,
                candidates.iter(),
                &active_set,
                &queue_set,
                &woken_snapshot,
                min_idle_secs,
            ) {
                {
                    let mut st = self.write_state();
                    if st.patrol_woken_parents.contains_key(&leader_plan.dedup_key) {
                        continue;
                    }
                    st.patrol_woken_parents
                        .insert(leader_plan.dedup_key, "woken".into());
                }
                let ok_posted = self
                    .post_swarm_board_message(
                        &leader_plan.root_task_id,
                        None,
                        "Swarm Monitor",
                        "monitor",
                        "note",
                        &leader_plan.board_note,
                        &[],
                    )
                    .is_ok();
                if !ok_posted {
                    if let Err(err) = self.wake_task_with_input_with_source(
                        &leader_plan.root_task_id,
                        leader_plan.fallback_input,
                        "swarm_board_monitor_root_wake",
                        Some("所有子任务已结束，唤醒 Leader 验收收口"),
                        "framework_watchdog",
                    ) {
                        eprintln!("[swarm-monitor] fallback wake {}: {err}", leader_plan.root_task_id);
                    }
                }
                woken.push(leader_plan.root_task_id);
            }
        }
        woken
    }
}

#[cfg(test)]
mod stall_diagnosis_and_recovery_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn callchain_last_activity_rolls_up_child_and_pinpoints_stalled_leaf_with_dispatch() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-diag-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("StallWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "修复导出超时".into(),
                    directive: "根因修复".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "子任务跑集成测试".into(),
                    directive: "执行测试".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let now = chrono::Utc::now();
        let ten_min_ago = (now - chrono::Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let twenty_sec_ago = (now - chrono::Duration::seconds(20))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        // Make parent Running & old (10m ago), child Running & active (20s ago)
        {
            let mut st = rt.state.write().unwrap();
            let p = st.tasks.get_mut(&parent.snapshot.task_id).unwrap();
            p.status = TaskStatus::Running;
            p.updated_at = ten_min_ago.clone();
            let c = st.tasks.get_mut(&child.snapshot.task_id).unwrap();
            c.status = TaskStatus::Running;
            c.updated_at = twenty_sec_ago.clone();
            c.plan_steps = vec![ha_types::PlanStep {
                id: "s1".into(),
                title: "编译并运行回归测试".into(),
                status: ha_types::PlanStepStatus::InProgress,
                previous_title: None,
            }];
            st.active.insert(parent.snapshot.task_id.clone());
            st.active.insert(child.snapshot.task_id.clone());
        }

        // 1) Active child means parent is NOT stalled and last_activity_at rolls up to child's 20s ago!
        let parent_snap = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
        let (last_act, diag_active) =
            rt.compute_callchain_activity_and_stall_at(&parent_snap, false, 300, now);
        assert_eq!(last_act, twenty_sec_ago);
        assert!(
            diag_active.is_none(),
            "parent with actively progressing child must NOT report stalled"
        );

        // 2) Now age child to 10m ago -> call-chain MUST pinpoint child & exact stuck step!
        {
            let mut st = rt.state.write().unwrap();
            let c = st.tasks.get_mut(&child.snapshot.task_id).unwrap();
            c.updated_at = ten_min_ago.clone();
        }
        let parent_snap2 = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
        let (last_act2, diag_stalled) =
            rt.compute_callchain_activity_and_stall_at(&parent_snap2, false, 300, now);
        assert_eq!(last_act2, ten_min_ago);
        let d = diag_stalled.expect("stalled child leaf must produce CallChainStallDiagnosis");
        assert!(d.suspected);
        assert_eq!(d.stalled_task_id, child.snapshot.task_id);
        assert_eq!(d.stuck_step, "计划步骤：编译并运行回归测试");
        assert_eq!(
            d.call_chain_path,
            vec![parent.snapshot.task_id.clone(), child.snapshot.task_id.clone()]
        );
        assert_eq!(d.explicit_target, explicit_key);

        // 3) One-click dispatch to Explicit Agent succeeds and appends audit event
        let disp = rt
            .dispatch_stall_inspection(&parent.snapshot.task_id, "explicit")
            .expect("dispatch_stall_inspection must succeed");
        assert_eq!(disp["ok"], true);
        assert_eq!(disp["targetAgentKey"].as_str(), Some(explicit_key.as_str()));
        let entries = rt
            .store
            .replay(&rt.store.journal_path(&parent.snapshot.task_id));
        assert!(
            entries
                .iter()
                .any(|e| e.kind == "task.stall_inspection_dispatched"),
            "stall inspection dispatch must be journaled"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_explicit_main_session_with_unfinished_input_recovers_on_restart() {
        let dir = std::env::temp_dir().join(format!(
            "ha-explicit-restart-recover-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg.clone(), true);
        let ws = rt.create_workspace("RecoverWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        // Simulate Explicit Main Session receiving a fresh Ticket input and getting cut off mid-run
        let exp = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "处理工单".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = exp.snapshot.task_id.clone();
        let jpath = rt.store.journal_path(&tid);
        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String("新派发的 Ticket tkt-0144".into()));
        rt.store.append(&jpath, "task.input", inp).unwrap();
        let mut st_ev = BTreeMap::new();
        st_ev.insert("holder".into(), Value::String(explicit_key.clone()));
        rt.store.append(&jpath, "task.started", st_ev).unwrap();
        drop(rt);

        // Boot a fresh runtime (skip_recovery = false -> runs real startup recovery)
        let rt_restarted = KernelRuntime::new(cfg, false);
        let recovered = rt_restarted.get_task(&tid).expect("task must reload");
        assert!(
            matches!(
                recovered.snapshot.status,
                TaskStatus::Queued | TaskStatus::Running | TaskStatus::Succeeded
            ),
            "interrupted Explicit Main Session with unfinished task.input MUST recover on restart, got {:?}",
            recovered.snapshot.status
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delegated_standby_parent_never_self_wakes_or_aborts_when_leaf_child_stalls() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-parent-protect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("StallProtectWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "父编排任务".into(),
                    directive: "派发子任务并等待".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(explicit_key),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "卡死的叶子 Worker".into(),
                    directive: "执行构建".into(),
                    project_id: Some(proj_id),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(implicit_key),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let parent_tid = parent.snapshot.task_id.clone();
        let child_tid = child.snapshot.task_id.clone();
        let mut st_ev = BTreeMap::new();
        st_ev.insert("note".into(), Value::String("started".into()));
        rt.store
            .append(&rt.store.journal_path(&parent_tid), "task.started", st_ev.clone())
            .unwrap();
        rt.store
            .append(&rt.store.journal_path(&child_tid), "task.started", st_ev)
            .unwrap();
        {
            let p_rebuilt = rt.store.rebuild_task_snapshot(&parent_tid).unwrap();
            let c_rebuilt = rt.store.rebuild_task_snapshot(&child_tid).unwrap();
            let mut st = rt.write_state();
            st.tasks.insert(parent_tid.clone(), p_rebuilt);
            st.tasks.insert(child_tid.clone(), c_rebuilt);
            // Even if parent were in `active` or parked in standby, only leaf child may be targeted.
            st.active.insert(child_tid.clone());
        }

        let future_now = chrono::Utc::now() + chrono::Duration::seconds(600);
        let alerted = rt.detect_stalled_active_tasks_at(300, future_now);
        assert_eq!(
            alerted,
            vec![child_tid.clone()],
            "tick 3: only leaf child must request recovery, never affect the parent"
        );
        assert!(rt.detect_stalled_active_tasks_at(300, future_now).is_empty());

        let parent_entries = rt.store.replay(&rt.store.journal_path(&parent_tid));
        assert!(
            !parent_entries.iter().any(|e| e.kind == "task.stall_self_wake"),
            "delegating parent must receive ZERO task.stall_self_wake entries"
        );
        assert!(
            !parent_entries.iter().any(|e| e.kind == "task.failed"),
            "delegating parent must NEVER be collateral-aborted into task.failed"
        );
        let child_entries = rt.store.replay(&rt.store.journal_path(&child_tid));
        assert!(
            !child_entries.iter().any(|e| e.kind == "task.failed"),
            "stall recovery must preserve the same task and checkpoint"
        );
        assert!(
            child_entries.iter().any(|e| {
                e.kind == "task.stalled"
                    && e.data.get("restartRequested") == Some(&Value::Bool(true))
            }),
            "the existing watchdog event must record the one-shot restart decision"
        );
        assert!(
            rt.read_state().pending_requeue.contains(&child_tid),
            "active task restart must wait for ActiveTaskGuard to release its lease"
        );
        let before = child_entries.iter().filter(|e| e.kind == "task.stalled").count();
        let repeated = rt.detect_stalled_active_tasks_at(300, future_now);
        assert!(repeated.is_empty(), "same stall evidence must not start a second recovery");
        let after = rt.store.replay(&rt.store.journal_path(&child_tid));
        assert_eq!(
            after.iter().filter(|e| e.kind == "task.stalled").count(),
            before,
            "duplicate checks must not duplicate recovery nudges"
        );

        let retry = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "bounded provider retry".into(),
                    directive: "complete after retry backoff".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let retry_tid = retry.snapshot.task_id.clone();
        let started_at = chrono::Utc::now();
        let mut started = BTreeMap::new();
        started.insert("note".into(), Value::String("retry runtime started".into()));
        rt.store
            .append(&rt.store.journal_path(&retry_tid), "task.started", started)
            .unwrap();
        let mut retry_delay = BTreeMap::new();
        retry_delay.insert("delayMs".into(), Value::from(60_000_u64));
        retry_delay.insert("attempt".into(), Value::from(1_u64));
        rt.store
            .append(&rt.store.journal_path(&retry_tid), "task.retry", retry_delay)
            .unwrap();
        let rebuilt = rt.store.rebuild_task_snapshot(&retry_tid).unwrap();
        {
            let mut st = rt.write_state();
            st.tasks.insert(retry_tid.clone(), rebuilt);
            st.active.insert(retry_tid.clone());
        }
        assert!(
            !rt.detect_stalled_active_tasks_at(5, started_at + chrono::Duration::seconds(20))
                .contains(&retry_tid),
            "watchdog must leave a task alone during its journaled bounded retry delay"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stalled_journal_write_failure_does_not_claim_or_stop_runtime() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-journal-failure-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "journal failure stall".into(),
                    directive: "must remain active if stall cannot be recorded".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let task_id = task.task_id.clone();
        rt.store
            .append(
                &rt.store.journal_path(&task_id),
                "task.started",
                BTreeMap::new(),
            )
            .unwrap();
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        {
            let mut st = rt.write_state();
            st.tasks.insert(
                task_id.clone(),
                rt.store.rebuild_task_snapshot(&task_id).unwrap(),
            );
            st.active.insert(task_id.clone());
            st.abort_txs.insert(task_id.clone(), abort_tx);
        }

        let journal = rt.store.journal_path(&task_id);
        std::fs::remove_file(&journal).unwrap();
        std::fs::create_dir(&journal).unwrap();
        let result = rt.detect_stalled_active_tasks_at(
            1,
            chrono::Utc::now() + chrono::Duration::seconds(600),
        );

        assert!(result.is_empty(), "an unrecorded restart is not acknowledged");
        assert!(!*abort_rx.borrow(), "journal failure must not cancel the active Runtime");
        let state = rt.read_state();
        assert!(state.active.contains(&task_id));
        assert!(!state.pending_requeue.contains(&task_id));
        assert!(!state
            .patrol_woken_parents
            .keys()
            .any(|key| key.starts_with(&format!("stall-restart-inflight:{task_id}:"))));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn record_task_real_progress_unifies_activity_version_and_stall_table() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-progress-sync-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Single-source progress sync".into(),
                    directive: "check".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = task.task_id.clone();

        let now = chrono::Utc::now();
        let t_old = (now - chrono::Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t_fail = (now - chrono::Duration::seconds(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t_ok = (now - chrono::Duration::seconds(5))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        {
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&tid) {
                s.status = TaskStatus::Running;
                s.created_at = t_old.clone();
                s.updated_at = t_old.clone();
            }
            st.active.insert(tid.clone());
        }

        // Initial progress records t_old
        let v0 = rt.tasks_version();
        assert_eq!(
            rt.record_task_real_progress(&tid, "model.text", None, &t_old, Some("初始输出"))
                .as_deref(),
            Some(t_old.as_str())
        );
        let v1 = rt.tasks_version();
        assert!(v1 > v0, "real progress must bump tasks_version");

        // Endpoint start and failed tool result must NOT advance last_activity_at or bump version
        rt.note_task_live_endpoint(&tid, "rcc-codex", "gpt-5.4");
        assert_eq!(
            rt.record_task_real_progress(&tid, "tool.result", Some(false), &t_fail, Some("失败重试"))
                .as_deref(),
            Some(t_old.as_str()),
            "failed tool.result must never mask stall last_activity_at"
        );
        assert_eq!(rt.tasks_version(), v1);

        let snap_mid = rt.get_task(&tid).unwrap().snapshot;
        let (act_mid, diag_mid) = rt.compute_callchain_activity_and_stall_at(&snap_mid, false, 300, now);
        assert_eq!(act_mid, t_old);
        assert!(diag_mid.is_some(), "task with only old progress + failed tool must stay stalled");

        // Successful tool.result advances last_activity_at, bumps tasks_version, and clears stall!
        assert_eq!(
            rt.record_task_real_progress(&tid, "tool.result", Some(true), &t_ok, Some("完成工具"))
                .as_deref(),
            Some(t_ok.as_str())
        );
        assert!(rt.tasks_version() > v1);
        let snap_ok = rt.get_task(&tid).unwrap().snapshot;
        let (act_ok, diag_ok) = rt.compute_callchain_activity_and_stall_at(&snap_ok, false, 300, now);
        assert_eq!(act_ok, t_ok);
        assert!(diag_ok.is_none(), "real progress must clear stall diagnosis immediately");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn execution_activity_events_advance_last_execution_at_without_masking_stall_diagnosis() {
        let dir = std::env::temp_dir().join(format!(
            "ha-exec-activity-sync-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Execution activity separation".into(),
                    directive: "check".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = task.task_id.clone();

        let now = chrono::Utc::now();
        let t_old = (now - chrono::Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t_fail = (now - chrono::Duration::seconds(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t_retry = (now - chrono::Duration::seconds(5))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        {
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&tid) {
                s.status = TaskStatus::Running;
                s.created_at = t_old.clone();
                s.updated_at = t_old.clone();
            }
            st.active.insert(tid.clone());
        }

        rt.record_task_real_progress(&tid, "model.text", None, &t_old, Some("初始输出"));
        rt.record_task_real_progress(&tid, "tool.result", Some(false), &t_fail, Some("失败重试"));
        assert_eq!(
            rt.record_task_execution_activity(&tid, "task.retry", &t_retry, Some("退避重试第 1 次"))
                .as_deref(),
            Some(t_retry.as_str())
        );

        let proj = rt.get_task(&tid).expect("projected task");
        assert_eq!(proj.last_execution_at, t_retry);
        assert_eq!(proj.live_stats.last_execution_at.as_deref(), Some(t_retry.as_str()));
        assert_eq!(proj.live_stats.last_activity_at.as_deref(), Some(t_old.as_str()));

        let snap_mid = proj.snapshot.clone();
        let (act_mid, diag_mid) = rt.compute_callchain_activity_and_stall_at(&snap_mid, false, 300, now);
        assert_eq!(act_mid, t_old);
        assert!(
            diag_mid.is_some(),
            "task.retry/failed tool must advance last_execution_at without masking stall diagnosis"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
