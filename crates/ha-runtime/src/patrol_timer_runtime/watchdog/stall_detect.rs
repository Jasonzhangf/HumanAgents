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
                if let Err(_closed) = tx.send(true) {}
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
            let hub_paused = Self::is_agent_paused_in_state(&st, hub_agent);
            plan_explicit_hub_lifecycle_wake(
                hub_agent,
                project_id,
                notice,
                &st.tasks,
                &st.active,
                &queue_vec,
                hub_paused,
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

    pub fn detect_zombie_lifecycle_tasks_at(
        self: &Arc<Self>,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let human_wait_ceo_timeout_secs = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_HUMAN_WAIT_CEO_TIMEOUT_SECS",
        );
        let human_wait_ceo_second_timeout_secs =
            ha_config::env_tuning_table::env_tuning_u64_or_default(
                "HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS",
            );
        self.detect_zombie_lifecycle_tasks_at_with_human_timeouts(
            threshold_secs,
            human_wait_ceo_timeout_secs,
            human_wait_ceo_second_timeout_secs,
            now,
        )
    }

    pub fn detect_zombie_lifecycle_tasks_at_with_human_timeout(
        self: &Arc<Self>,
        threshold_secs: u64,
        human_wait_ceo_timeout_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let human_wait_ceo_second_timeout_secs =
            ha_config::env_tuning_table::env_tuning_u64_or_default(
                "HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS",
            );
        self.detect_zombie_lifecycle_tasks_at_with_human_timeouts(
            threshold_secs,
            human_wait_ceo_timeout_secs,
            human_wait_ceo_second_timeout_secs,
            now,
        )
    }

    /// Full-lifecycle zombie watchdog powered by single-pass `S7ZombieAndSwarmDeadlockPlan`.
    pub fn detect_zombie_lifecycle_tasks_at_with_human_timeouts(
        self: &Arc<Self>,
        threshold_secs: u64,
        human_wait_ceo_timeout_secs: u64,
        human_wait_ceo_second_timeout_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let gate_paused = self.get_startup_inference_gate().paused;
        if gate_paused {
            return Vec::new();
        }
        let all_tickets = self.list_structured_tickets(None);
        let tickets_by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> = all_tickets
            .iter()
            .map(|t| (t.ticket_id.as_str(), t))
            .collect();
        let paused_task_ids: HashSet<String> = self
            .paused_tasks_table()
            .read_or_default()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let plan_out = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let queue_vec: Vec<String> = st.queue.iter().cloned().collect();
            let paused_projects: HashSet<String> = st
                .inference_pause
                .paused_projects
                .keys()
                .cloned()
                .collect();
            let paused_agents: HashSet<String> = st
                .inference_pause
                .paused_agents
                .keys()
                .cloned()
                .collect();
            let registered_agents = Self::collect_registered_agent_keys_in_state(&st);
            let resolve_hub = |snap: &TaskSnapshot| {
                Self::resolve_registered_explicit_hub_in_state(
                    &st.tasks,
                    &tickets_by_id,
                    &registered_agents,
                    snap,
                )
            };
            let ctx = ZombieDeadlockContext {
                tasks: &st.tasks,
                active: &st.active,
                queue: &queue_vec,
                patrol_woken_parents: &st.patrol_woken_parents,
                startup_gate_paused: gate_paused,
                paused_projects: &paused_projects,
                paused_agents: &paused_agents,
                paused_task_ids: &paused_task_ids,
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
                        human_wait_ceo_timeout_secs,
                        human_wait_ceo_second_timeout_secs,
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
            if let Err(err) = self.send_agent_comm(
                "framework-monitor",
                &cf.base_owner,
                "内部协调超时已自动收敛",
                &cf.reason,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                    cf.base_owner
                );
            }
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": cf.task_id, "status": "failed", "reason": "coordination_timeout" }),
            );
            self.cascade_stop_live_descendants_on_parent_death(
                &cf.task_id,
                TaskStatus::Failed,
                false,
                "coordination_timeout",
            );
            recovered.push(cf.task_id);
        }

        for bw in plan_out.blocked_wakes {
            let snap_opt = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.patrol_woken_parents.insert(bw.retry_key, bw.retry_value);
                st.tasks.get(&bw.task_id).cloned()
            };
            if let Err(err) = self.send_agent_comm(
                "framework-monitor",
                &bw.wake_target,
                "待裁决任务超时唤醒",
                &bw.notice,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                    bw.wake_target
                );
            }
            if let Some(snap) = snap_opt {
                if let Err(err) = self.wake_manager_for_approval_triage(
                    &snap,
                    &bw.wake_target,
                    "framework-monitor",
                    &bw.notice,
                    "",
                ) {
                    eprintln!(
                        "[ha-runtime][watchdog] wake_manager_for_approval_triage for {} failed: {err}",
                        bw.wake_target
                    );
                }
            }
            recovered.push(bw.task_id);
        }

        for esc in plan_out.human_timeout_ceo_escalations {
            let snap_opt = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.contains_key(&esc.retry_key) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(esc.retry_key.clone(), format!("escalated:{}", now.timestamp()));
                st.tasks.get(&esc.task_id).cloned()
            };
            let Some(mut snap) = snap_opt else {
                continue;
            };
            let (stage_label, inbox_prefix, wake_source) = match esc.stage {
                ha_operators::subjects::s7_stall_deadlock_plan::HumanTimeoutEscalationStage::PrincipleCheckOrNotifyUser => (
                    "first_principle_check",
                    "交互超时核对用户原则",
                    "human_wait_timeout_ceo",
                ),
                ha_operators::subjects::s7_stall_deadlock_plan::HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision => (
                    "second_autonomous_decision",
                    "交互二次超时自行抉择",
                    "human_wait_second_timeout_ceo",
                ),
            };
            if !esc.has_blocked_capability {
                if let Some(mut ap) = snap.pending_approval.clone() {
                    if ap.current_approver != ha_types::DEFAULT_CEO_AGENT_KEY {
                        ap.current_approver = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
                        let ev_kind = if snap.status == TaskStatus::Waiting {
                            "task.waiting"
                        } else {
                            "task.blocked"
                        };
                        let mut m = BTreeMap::new();
                        m.insert("reason".into(), Value::String(ap.reason.clone()));
                        m.insert("question".into(), Value::String(ap.reason.clone()));
                        m.insert(
                            "proxyAgent".into(),
                            Value::String(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                        );
                        if !esc.options.is_empty() {
                            let opt_vals: Vec<Value> =
                                esc.options.iter().map(|s| json!({ "label": s })).collect();
                            m.insert("options".into(), Value::Array(opt_vals));
                        }
                        if let Ok(v) = serde_json::to_value(&ap) {
                            m.insert("approval".into(), v);
                        }
                        if let Err(err) = self
                            .store
                            .append(&self.store.journal_path(&esc.task_id), ev_kind, m)
                        {
                            eprintln!(
                                "[ha-runtime][watchdog] failed to persist human-wait CEO escalation for {}: {err}",
                                esc.task_id
                            );
                            continue;
                        }
                        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&esc.task_id) {
                            snap = rebuilt.clone();
                            self.state
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .tasks
                                .insert(esc.task_id.clone(), rebuilt);
                        }
                    }
                }
            }
            if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                target_agent_key: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                category: ha_types::InboxCategory::Approval,
                priority: ha_types::InboxPriority::P0,
                title: format!("{inbox_prefix} [{}]：{}", esc.project_id, snap.title),
                summary: esc.question.chars().take(240).collect(),
                source: esc.explicit_agent.clone(),
                dedupe_key: Some(esc.retry_key.clone()),
                ref_task_id: Some(esc.task_id.clone()),
                ref_ticket_id: snap.ticket_id.clone(),
            }) {
                eprintln!(
                    "[ha-runtime][watchdog] failed to enqueue CEO inbox for timed-out human wait {}: {err}",
                    esc.task_id
                );
            }
            if self.wake_idle_ticket_holder_for_delivery(
                ha_types::DEFAULT_CEO_AGENT_KEY,
                Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                wake_source,
                &esc.notice,
                Some(&esc.retry_key),
            ) {
                self.drain_queue();
            }
            self.broadcast_update(
                "task.escalation",
                json!({
                    "taskId": esc.task_id,
                    "currentApprover": if esc.has_blocked_capability { "human" } else { ha_types::DEFAULT_CEO_AGENT_KEY },
                    "humanWaitTimeoutEscalated": true,
                    "humanWaitTimeoutStage": stage_label,
                }),
            );
            recovered.push(esc.task_id);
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
                if let Err(err) = self.send_agent_comm(
                    "framework-monitor",
                    &pw.fallback_hub,
                    "孤儿待验收子任务收口提醒",
                    &pw.notice,
                ) {
                    eprintln!(
                        "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                        pw.fallback_hub
                    );
                }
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
            if let Err(err) = self.send_agent_comm(
                "framework-monitor",
                &hn.hub_agent,
                hn.comm_subject,
                &hn.notice,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                    hn.hub_agent
                );
            }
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

    pub fn check_and_unstick_swarm_board_deadlocks_with_threshold(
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
            let unseen = if let Some(fresh) = fresh_snap.as_ref().filter(|_| {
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
                if self
                    .read_state()
                    .patrol_woken_parents
                    .contains_key(&leader_plan.dedup_key)
                {
                    continue;
                }
                if let Err(err) = self.post_swarm_board_message(
                    &leader_plan.root_task_id,
                    None,
                    "Swarm Monitor",
                    "monitor",
                    "note",
                    &leader_plan.board_note,
                    &[],
                ) {
                    eprintln!(
                        "[ha-runtime][watchdog] post_swarm_board_message for {} failed: {err}",
                        leader_plan.root_task_id
                    );
                }
                let wake_ev_id = format!("watchdog-root-wake:{}", leader_plan.dedup_key);
                match self.wake_task_with_correlated_input(
                    &leader_plan.root_task_id,
                    leader_plan.fallback_input,
                    "swarm_board_monitor_root_wake",
                    Some("所有子任务已结束，唤醒 Leader 验收收口"),
                    "framework_watchdog",
                    Some(&wake_ev_id),
                ) {
                    Ok(_) => {
                        self.write_state()
                            .patrol_woken_parents
                            .insert(leader_plan.dedup_key, "woken".into());
                        woken.push(leader_plan.root_task_id);
                    }
                    Err(err) => {
                        eprintln!(
                            "[swarm-monitor] root leader wake {}: {err}",
                            leader_plan.root_task_id
                        );
                    }
                }
            }
        }
        woken
    }
}

