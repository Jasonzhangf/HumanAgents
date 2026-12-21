use super::*;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::fsm::ReviewWakeupRouteAction;
use ha_operators::subjects::s7_watchdog_repair_plan::{
    s7_watchdog_anomaly_repair_plan, AdmittedWatchdogRepairBody, WatchdogAutoCloseReason,
    WatchdogRepairContext, WatchdogRepairPlanRequest,
};
use ha_types::WatchdogSweepPhase;
use pipeline_runtime::ontology::CompositeChip;

const MAX_PATROL_WOKEN_PARENTS: usize = 2_048;

#[derive(Default)]
struct WatchdogSweepCtx {
    reconcile: Value,
    anomaly_ids: Vec<String>,
    woken_parents: Vec<String>,
    woken_reviewers: Vec<String>,
    woken_orphan_tickets: Vec<String>,
    reported_provider_error_tickets: Vec<String>,
    output: Value,
}

impl KernelRuntime {
    /// Table-driven 5-phase watchdog state-anomaly & child-wave settlement sweep planned
    /// through `S7_WATCHDOG_SWEEP` + single-pass `S7WatchdogAnomalyRepairPlan`.
    pub fn inspect_task_anomalies(self: &Arc<Self>) -> Value {
        let admitted = {
            use ha_operators::subjects::s7_patrol_telemetry::{s7_watchdog_sweep, WatchdogSweepRequest, DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE};
            use pipeline_runtime::ontology::CompositeChip;
            let __pid: Option<&str> = None;
            s7_watchdog_sweep()
                .run(
                    &DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE,
                    WatchdogSweepRequest {
                        sweep_id: "watchdog-anomaly-sweep".to_string(),
                        project_id: __pid.map(ToString::to_string),
                        include_ticket_holders: true,
                        persist_on_changes: true,
                    },
                )
                .map_err(ha_types::KernelError::Invalid)
        }
            .expect("S7_WATCHDOG_SWEEP must admit global watchdog anomaly sweep");
        let include_tickets = admitted
            .phase_plan
            .phases()
            .contains(&WatchdogSweepPhase::SweepUnattendedTicketHolders);

        let mut ctx = WatchdogSweepCtx::default();
        let mut plan_opt: Option<AdmittedWatchdogRepairBody> = None;

        for phase in admitted.phase_plan.phases() {
            if *phase != WatchdogSweepPhase::ReconcileGlobalLedgers
                && *phase != WatchdogSweepPhase::PersistAndFinalizeSweep
                && plan_opt.is_none()
            {
                plan_opt = Some(self.compute_single_pass_watchdog_repair_plan(include_tickets));
            }
            match phase {
                WatchdogSweepPhase::ReconcileGlobalLedgers => {
                    ctx.reconcile = self.reconcile_global_ticket_and_bug_states();
                }
                WatchdogSweepPhase::SweepMissingLivePoolOrphans => {
                    if let Some(plan) = plan_opt.as_ref() {
                        self.apply_orphan_anomaly_plans(&plan.orphan_anomalies, &mut ctx.anomaly_ids);
                    }
                }
                WatchdogSweepPhase::AlertAbnormalChildrenImmediate => {
                    if let Some(plan) = plan_opt.as_ref() {
                        self.apply_abnormal_and_dead_node_plans(plan, &mut ctx.anomaly_ids);
                    }
                }
                WatchdogSweepPhase::WakeSettledChildWaves => {
                    if let Some(plan) = plan_opt.as_ref() {
                        self.apply_settled_child_wave_plans(plan, &mut ctx.woken_parents);
                    }
                }
                WatchdogSweepPhase::WakeReadyForReviewOwners => {
                    if let Some(plan) = plan_opt.as_ref() {
                        self.apply_ready_for_review_wake_plans(
                            &plan.ready_for_review_wakes,
                            &mut ctx.woken_reviewers,
                        );
                        self.apply_ready_for_review_timeout_plans(
                            &plan.ready_for_review_timeouts,
                            &mut ctx.anomaly_ids,
                        );
                    }
                }
                WatchdogSweepPhase::SweepUnattendedTicketHolders => {
                    if let Some(plan) = plan_opt.as_ref() {
                        self.apply_ticket_holder_watchdog_plans(
                            plan,
                            &mut ctx.anomaly_ids,
                            &mut ctx.woken_orphan_tickets,
                            &mut ctx.reported_provider_error_tickets,
                        );
                    }
                }
                WatchdogSweepPhase::PersistAndFinalizeSweep => {
                    self.prune_patrol_woken_parents_cap();
                    if admitted.phase_plan.should_persist_woken_state(
                        &ctx.anomaly_ids,
                        &ctx.woken_parents,
                        &ctx.woken_reviewers,
                        &ctx.woken_orphan_tickets,
                        &ctx.reported_provider_error_tickets,
                    ) {
                        self.persist_watchdog_woken_state();
                    }
                    ctx.output = json!({
                        "ok": true,
                        "reconcile": ctx.reconcile,
                        "anomalyIds": ctx.anomaly_ids,
                        "wokenParents": ctx.woken_parents,
                        "wokenReviewers": ctx.woken_reviewers,
                        "wokenOrphanTickets": ctx.woken_orphan_tickets,
                        "reportedProviderErrorTickets": ctx.reported_provider_error_tickets,
                    });
                }
            }
        }
        ctx.output
    }


    fn prune_patrol_woken_parents_cap(&self) {
        let mut st = self.write_state();
        if st.patrol_woken_parents.len() <= MAX_PATROL_WOKEN_PARENTS {
            return;
        }
        let live_ids: HashSet<String> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && !t.status.is_terminal()
            })
            .map(|t| t.task_id.clone())
            .collect();
        let excess = st.patrol_woken_parents.len() - MAX_PATROL_WOKEN_PARENTS;
        let non_live_keys: Vec<String> = st
            .patrol_woken_parents
            .keys()
            .filter(|key| !key.split(':').any(|seg| live_ids.contains(seg)))
            .take(excess)
            .cloned()
            .collect();
        for key in non_live_keys {
            st.patrol_woken_parents.remove(&key);
        }
        if st.patrol_woken_parents.len() > MAX_PATROL_WOKEN_PARENTS {
            let remaining_excess = st.patrol_woken_parents.len() - MAX_PATROL_WOKEN_PARENTS;
            let extra_keys: Vec<String> = st
                .patrol_woken_parents
                .keys()
                .take(remaining_excess)
                .cloned()
                .collect();
            for key in extra_keys {
                st.patrol_woken_parents.remove(&key);
            }
        }
    }

    fn compute_single_pass_watchdog_repair_plan(
        &self,
        include_ticket_holders: bool,
    ) -> AdmittedWatchdogRepairBody {
        let all_tickets = if include_ticket_holders {
            self.list_structured_tickets(None)
        } else {
            Vec::new()
        };
        let registered_agents = self.collect_registered_agent_keys();
        let default_pid = self.config.default_provider_id.clone();

        let (
            tasks_snap,
            active_snap,
            queue_snap,
            woken_snap,
            auto_projs,
            startup_paused,
            paused_agents,
            paused_projects,
            default_circuit_open,
        ) = {
            let st = self.read_state();
            let auto_projs: HashSet<String> = st
                .workspaces
                .workspaces
                .iter()
                .flat_map(|w| w.projects.iter())
                .filter(|p| p.auto_dispatch_bugs_enabled)
                .map(|p| p.id.clone())
                .collect();
            let paused_agents: HashSet<String> =
                st.inference_pause.paused_agents.keys().cloned().collect();
            let paused_projects: HashSet<String> =
                st.inference_pause.paused_projects.keys().cloned().collect();
            let default_open = default_pid
                .as_deref()
                .is_some_and(|pid| Self::is_provider_circuit_open_in_state(&st, pid));
            let mut tasks_snap: HashMap<String, TaskSnapshot> = st
                .tasks
                .iter()
                .filter(|(_, t)| !t.archived)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let referenced_ids: Vec<String> = tasks_snap
                .values()
                .flat_map(|t| {
                    t.parent_task_id
                        .iter()
                        .chain(t.depends_on.iter())
                        .map(|s| s.trim().to_string())
                })
                .filter(|id| !id.is_empty() && !tasks_snap.contains_key(id))
                .collect();
            for id in referenced_ids {
                if let Some(t) = st.tasks.get(&id) {
                    tasks_snap.insert(id, t.clone());
                }
            }
            (
                tasks_snap,
                st.active.clone(),
                st.queue.iter().cloned().collect::<Vec<_>>(),
                st.patrol_woken_parents.clone(),
                auto_projs,
                st.startup_inference_gate.paused,
                paused_agents,
                paused_projects,
                default_open,
            )
        };

        let resolve_hub = |t: &TaskSnapshot| self.resolve_registered_explicit_hub(t);
        let repair_ctx = WatchdogRepairContext {
            tasks: &tasks_snap,
            active: &active_snap,
            queue: &queue_snap,
            patrol_woken_parents: &woken_snap,
            registered_agents: &registered_agents,
            auto_dispatch_enabled_projects: &auto_projs,
            startup_gate_paused: startup_paused,
            paused_agents: &paused_agents,
            paused_projects: &paused_projects,
            default_provider_id: default_pid.as_deref(),
            default_provider_circuit_open: default_circuit_open,
            all_tickets: &all_tickets,
            is_shared_main_session: &Self::is_shared_main_session_task,
            resolve_fallback_explicit_hub: &resolve_hub,
        };
        let res = s7_watchdog_anomaly_repair_plan()
            .run(
                &repair_ctx,
                WatchdogRepairPlanRequest {
                    now_epoch_secs: chrono::Utc::now().timestamp(),
                    include_ticket_holders,
                },
            )
            .expect("S7WatchdogAnomalyRepairPlan is total over snapshot facts");
        *res.0
    }

    fn apply_orphan_anomaly_plans(
        &self,
        plans: &[ha_operators::subjects::s7_watchdog_repair_plan::OrphanLivePoolPlan],
        anomaly_ids: &mut Vec<String>,
    ) {
        for p in plans {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&p.signature) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(p.signature.clone(), "notified".into());
            }
            if let Err(err) = self.send_agent_comm(
                "framework-monitor",
                &p.holder,
                "任务状态异常通知",
                &p.notice,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                    p.holder
                );
            }
            if let Some(ref creator) = p.creator_to_notify {
                if let Err(err) = self.send_agent_comm(
                    "framework-monitor",
                    creator,
                    "派发任务状态异常通知",
                    &p.notice,
                ) {
                    eprintln!(
                        "[ha-runtime][watchdog] send_agent_comm to {creator} failed: {err}"
                    );
                }
            }
            self.broadcast_update(
                "task.state_anomaly",
                json!({ "taskId": p.task_id, "reason": "missing_from_live_pool" }),
            );
            anomaly_ids.push(p.task_id.clone());
        }
    }

    fn apply_abnormal_and_dead_node_plans(
        self: &Arc<Self>,
        plan: &AdmittedWatchdogRepairBody,
        anomaly_ids: &mut Vec<String>,
    ) {
        if !plan.prune_orphan_child_ids.is_empty() {
            let mut remaining: Vec<String> = plan.prune_orphan_child_ids.clone();
            let max_passes = remaining.len();
            for _ in 0..max_passes {
                let mut next = Vec::new();
                let mut progressed = false;
                for tid in remaining {
                    if self.remove_task_entry(&tid) {
                        progressed = true;
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "removed": true }),
                        );
                        anomaly_ids.push(tid);
                    } else {
                        next.push(tid);
                    }
                }
                remaining = next;
                if !progressed || remaining.is_empty() {
                    break;
                }
            }
        }
        for p in &plan.abnormal_child_alerts {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&p.signature) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(p.signature.clone(), "notified".into());
            }
            if let Err(err) = self.send_agent_comm(
                "framework-monitor",
                &p.target_agent,
                "子任务异常停止/失败通知",
                &p.notice,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                    p.target_agent
                );
            }
            self.broadcast_update(
                "task.child_abnormal",
                json!({
                    "childTaskId": p.child_task_id,
                    "parentTaskId": p.parent_task_id,
                    "status": p.status,
                    "targetAgent": p.target_agent,
                }),
            );
            anomaly_ids.push(p.child_task_id.clone());
        }

        for d in &plan.dead_node_rebuild_alerts {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&d.signature) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(d.signature.clone(), "notified".into());
            }
            if self
                .wake_task_with_correlated_input(
                    &d.parent_task_id,
                    &d.notice,
                    "dead_node_rebuild",
                    Some("侦测到死节点，通知派发者重建"),
                    "framework-monitor",
                    Some(&d.signature),
                )
                .is_err()
            {
                if let Err(err) = self.send_agent_comm(
                    "framework-monitor",
                    &d.target_agent,
                    "死节点重建通知",
                    &d.notice,
                ) {
                    eprintln!(
                        "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                        d.target_agent
                    );
                }
            }
            self.broadcast_update(
                "task.child_abnormal",
                json!({
                    "childTaskId": d.child_task_id,
                    "parentTaskId": d.parent_task_id,
                    "status": d.status,
                    "targetAgent": d.target_agent,
                    "deadNodeRebuild": true,
                    "deadDeps": d.dead_dep_ids,
                }),
            );
            anomaly_ids.push(d.child_task_id.clone());
        }

        for fc in &plan.auto_close_tasks {
            let tid = fc.task_id.as_str();
            if fc.needs_stopped_checkpoint {
                if let Err(err) = commit_checkpoint(
                    &self.store,
                    tid,
                    CommitCheckpointInput {
                        outcome: "stopped".into(),
                        summary: fc.summary.to_string(),
                        turn_count: fc.turn_count,
                        compressed: Some(ha_types::CompressedCheckpoint {
                            summary: fc.summary.to_string(),
                            purpose: Some(fc.title.clone()),
                            process: Some(fc.process_label.to_string()),
                            result: Some(fc.summary.to_string()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: Vec::new(),
                        }),
                        recovery_state: None,
                    },
                ) {
                    eprintln!(
                        "ERROR: could not persist watchdog auto-close checkpoint for task {tid}: {err}"
                    );
                    continue;
                }
            }
            match ha_operators::task_ops::task_close_op(
                &self.store,
                tid,
                "admin",
                &[],
                fc.close_outcome,
                Some(fc.summary),
            ) {
                Ok(closed) => {
                    let abort_tx = {
                        let mut st = self.write_state();
                        st.tasks.insert(fc.task_id.clone(), closed);
                        st.queue.retain(|id| id != tid);
                        st.pending_requeue.remove(tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, tid);
                        st.active.remove(tid);
                        st.abort_txs.remove(tid)
                    };
                    if let Some(tx) = abort_tx {
                        if let Err(_closed) = tx.send(true) {}
                    }
                    let payload = match fc.reason {
                        WatchdogAutoCloseReason::ForcedDeadNodeKill => json!({
                            "taskId": tid,
                            "closed": true,
                            "outcome": fc.close_outcome,
                            "forcedDeadNodeKill": true,
                        }),
                        WatchdogAutoCloseReason::OrphanTerminalAutoClose => json!({
                            "taskId": tid,
                            "closed": true,
                            "outcome": fc.close_outcome,
                            "orphanTerminalAutoClosed": true,
                        }),
                        WatchdogAutoCloseReason::ReviewAcceptanceTimeout => json!({
                            "taskId": tid,
                            "closed": true,
                            "outcome": fc.close_outcome,
                            "reviewAcceptanceTimeout": true,
                        }),
                    };
                    self.broadcast_update("task.updated", payload);
                    anomaly_ids.push(fc.task_id.clone());
                }
                Err(err) => {
                    eprintln!(
                        "ERROR: could not persist watchdog auto-close for task {tid}: {err}"
                    );
                }
            }
        }
    }

    fn apply_settled_child_wave_plans(
        self: &Arc<Self>,
        plan: &AdmittedWatchdogRepairBody,
        woken_parents: &mut Vec<String>,
    ) {
        for req_wave in &plan.active_requeue_waves {
            if self
                .record_task_input_with_event_id(
                    &req_wave.parent_task_id,
                    &req_wave.continuation_directive,
                    "framework-monitor",
                    None,
                    &[],
                    false,
                    Some(&req_wave.event_id),
                )
                .is_err()
            {
                continue;
            }
            let finished_while_writing = {
                let mut st = self.write_state();
                st.patrol_woken_parents
                    .insert(req_wave.parent_task_id.clone(), req_wave.signature.clone());
                if st.active.contains(&req_wave.parent_task_id) {
                    st.pending_requeue.insert(req_wave.parent_task_id.clone());
                    false
                } else {
                    true
                }
            };
            if finished_while_writing {
                match self.enqueue(&req_wave.parent_task_id) {
                    Ok(_) => woken_parents.push(req_wave.parent_task_id.clone()),
                    Err(err) => {
                        eprintln!(
                            "[ha-runtime][watchdog] failed to enqueue parent task {} after active wave finished: {err}",
                            req_wave.parent_task_id
                        );
                    }
                }
            }
        }

        for w in &plan.full_parent_wave_wakes {
            self.write_state()
                .patrol_woken_parents
                .insert(w.parent_task_id.clone(), w.signature.clone());
            let wm = BTreeMap::from([
                ("signature".into(), Value::String(w.signature.clone())),
                ("childCount".into(), Value::from(w.child_count as u64)),
                (
                    "succeededCount".into(),
                    Value::from(w.succeeded_count as u64),
                ),
            ]);
            if let Err(err) = self.store.append(
                &self.store.journal_path(&w.parent_task_id),
                "task.patrol_wakeup",
                wm,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.patrol_wakeup for {}: {err}",
                    w.parent_task_id
                );
                continue;
            }
            let inp = BTreeMap::from([
                (
                    "text".into(),
                    Value::String(w.continuation_directive.clone()),
                ),
                ("source".into(), Value::String("framework-monitor".into())),
            ]);
            if let Err(err) = self.store.append(
                &self.store.journal_path(&w.parent_task_id),
                "task.input",
                inp,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.input for {}: {err}",
                    w.parent_task_id
                );
                continue;
            }
            let upd = BTreeMap::from([
                ("stage".into(), Value::String("executing".into())),
                ("progressNote".into(), Value::String(w.progress_note.clone())),
            ]);
            if let Err(err) = self.store.append(
                &self.store.journal_path(&w.parent_task_id),
                "task.updated",
                upd,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.updated for {}: {err}",
                    w.parent_task_id
                );
                continue;
            }
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&w.parent_task_id) {
                self.write_state()
                    .tasks
                    .insert(w.parent_task_id.clone(), rebuilt);
            }
            if let Err(err) = self.send_agent_comm(
                "framework-monitor",
                &w.target_agent,
                "子任务已全部结束·自动唤醒",
                &w.continuation_directive,
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] send_agent_comm to {} failed: {err}",
                    w.target_agent
                );
            }
            if ha_operators::subjects::s11_projection::evaluate_session_chat_persistence(
                "subtask_receipt",
            )
            .is_ok_and(|d| d.persist_to_chat)
            {
                self.append_human_event_chat(
                    &w.target_agent,
                    Some(&w.parent_task_id),
                    w.event_card.clone(),
                    &w.human_summary,
                );
            }
            self.broadcast_update(
                "patrol.wakeup",
                json!({
                    "parentTaskId": w.parent_task_id,
                    "targetAgent": w.target_agent,
                    "childCount": w.child_count,
                    "succeededCount": w.succeeded_count,
                    "failedCount": w.failed_count,
                }),
            );
            match self.enqueue(&w.parent_task_id) {
                Ok(_) => woken_parents.push(w.parent_task_id.clone()),
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][watchdog] failed to enqueue parent task {} during full wave wakeup: {err}",
                        w.parent_task_id
                    );
                }
            }
        }
    }

    fn apply_ready_for_review_wake_plans(
        self: &Arc<Self>,
        plans: &[ha_operators::subjects::s7_watchdog_repair_plan::ReadyForReviewWakePlan],
        woken_reviewers: &mut Vec<String>,
    ) {
        let mut any_needs_drain = false;
        for r in plans {
            if r.is_orphan_fallback && !r.is_ceo_escalation {
                let from_actor = if r.raw_owner.is_empty() {
                    "framework-monitor"
                } else {
                    r.raw_owner.as_str()
                };
                if let Ok(handed) = task_handoff_op(
                    &self.store,
                    &r.task_id,
                    from_actor,
                    &r.target_owner,
                    r.owner_epoch,
                    TaskStage::ReadyForReview,
                    Some("orphan_subagent_fallback_to_explicit"),
                    Some("父任务已关闭或不存在，自动兜底回流给交互 Agent 核查并重派或收口"),
                ) {
                    self.write_state().tasks.insert(r.task_id.clone(), handed);
                }
            }
            let delivery_succeeded = match r.route_action {
                ReviewWakeupRouteAction::EnqueueTaskDirectly => {
                    match self.record_task_input_with_event_id(
                        &r.task_id,
                        &r.review_directive,
                        "framework_review_wakeup",
                        None,
                        &[],
                        false,
                        Some(&r.delivery_event_id),
                    ) {
                        Ok(_) => {
                            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&r.task_id) {
                                self.write_state().tasks.insert(r.task_id.clone(), rebuilt);
                            }
                            self.enqueue(&r.task_id).is_ok()
                        }
                        Err(_) => false,
                    }
                }
                ReviewWakeupRouteAction::WakeTargetOwnerRuntime => {
                    let wakeup_kind = if r.is_ceo_escalation {
                        "review_wakeup_ceo_escalation"
                    } else if r.is_orphan_fallback {
                        "orphan_review_wakeup"
                    } else {
                        "review_wakeup"
                    };
                    self.wake_idle_ticket_holder_for_delivery(
                        &r.target_owner,
                        r.project_id.as_deref(),
                        wakeup_kind,
                        &r.review_directive,
                        Some(&r.delivery_event_id),
                    )
                }
            };
            let commit = ha_operators::fsm::evaluate_review_wakeup_commit_policy(
                ha_operators::fsm::ReviewWakeupCommitFacts {
                    route_action: r.route_action,
                    delivery_succeeded,
                },
            );
            any_needs_drain |= commit.needs_drain_queue;
            if !commit.mark_woken_and_record_journal {
                continue;
            }
            self.write_state().patrol_woken_parents.insert(
                r.signature.clone(),
                ha_operators::fsm::format_review_wakeup_marker(
                    r.next_attempt,
                    r.recorded_at_epoch_secs,
                ),
            );
            let wm = BTreeMap::from([
                ("signature".into(), Value::String(r.signature.clone())),
                ("owner".into(), Value::String(r.target_owner.clone())),
                ("attempt".into(), Value::from(r.next_attempt)),
                ("deliveryEventId".into(), Value::String(r.delivery_event_id.clone())),
            ]);
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(&r.task_id), "task.review_wakeup", wm)
            {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.review_wakeup for {}: {err}",
                    r.task_id
                );
            }
            let upd = BTreeMap::from([(
                "progressNote".into(),
                Value::String("已唤醒发起人向用户汇报并验收收口".into()),
            )]);
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(&r.task_id), "task.updated", upd)
            {
                eprintln!(
                    "[ha-runtime][watchdog] failed to append task.updated after review wakeup for {}: {err}",
                    r.task_id
                );
            }
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&r.task_id) {
                self.write_state().tasks.insert(r.task_id.clone(), rebuilt);
            }
            self.broadcast_update(
                "task.review_wakeup",
                json!({
                    "taskId": r.task_id,
                    "owner": r.target_owner,
                    "orphanFallback": r.is_orphan_fallback,
                    "attempt": r.next_attempt,
                }),
            );
            woken_reviewers.push(r.task_id.clone());
        }
        if !woken_reviewers.is_empty() {
            self.persist_watchdog_woken_state();
        }
        if any_needs_drain {
            self.drain_queue();
        }
    }

    fn apply_ready_for_review_timeout_plans(
        self: &Arc<Self>,
        plans: &[ha_operators::subjects::s7_watchdog_repair_plan::ReadyForReviewTimeoutPlan],
        anomaly_ids: &mut Vec<String>,
    ) {
        for t in plans {
            let tid = t.task_id.as_str();
            if let Err(err) = commit_checkpoint(
                &self.store,
                tid,
                CommitCheckpointInput {
                    outcome: "failed".into(),
                    summary: t.summary.clone(),
                    turn_count: t.turn_count,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: t.summary.clone(),
                        purpose: Some(t.title.clone()),
                        process: Some("待验收超时自动失败收口".into()),
                        result: Some(t.summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            ) {
                eprintln!(
                    "[ha-runtime][watchdog] could not persist review-timeout checkpoint for {tid}: {err}"
                );
                continue;
            }
            match ha_operators::task_ops::task_close_with_delivery_op(
                &self.store,
                tid,
                "admin",
                &[],
                "failed",
                Some(&t.summary),
                Some(ha_types::DeliveryOutcome::Rejected),
            ) {
                Ok(closed) => {
                    let abort_tx = {
                        let mut st = self.write_state();
                        st.tasks.insert(t.task_id.clone(), closed);
                        st.queue.retain(|id| id != tid);
                        st.pending_requeue.remove(tid);
                        st.patrol_woken_parents.remove(&t.signature);
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, tid);
                        st.active.remove(tid);
                        st.abort_txs.remove(tid)
                    };
                    if let Some(tx) = abort_tx {
                        if let Err(_closed) = tx.send(true) {}
                    }
                    if let Err(err) = self.send_agent_comm(
                        "framework-monitor",
                        &t.notify_owner,
                        "待验收超时自动失败收口",
                        &t.notice,
                    ) {
                        eprintln!(
                            "[ha-runtime][watchdog] send_agent_comm timeout notice to {} failed: {err}",
                            t.notify_owner
                        );
                    }
                    if let Err(err) = self.append_chat_with_delivery_id(
                        "system",
                        &t.notice,
                        Some(&t.notify_owner),
                        Some(tid),
                        &[],
                        Some(&t.delivery_event_id),
                    ) {
                        eprintln!(
                            "[ha-runtime][watchdog] append_chat_with_delivery_id timeout notice failed for {tid}: {err}"
                        );
                    }
                    self.broadcast_update(
                        "task.updated",
                        json!({
                            "taskId": tid,
                            "status": "failed",
                            "stage": "closed",
                            "reviewAcceptanceTimeout": true,
                            "reason": format!("{:?}", WatchdogAutoCloseReason::ReviewAcceptanceTimeout),
                        }),
                    );
                    anomaly_ids.push(t.task_id.clone());
                    self.persist_watchdog_woken_state();
                }
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][watchdog] failed to close timed-out ReadyForReview task {tid}: {err}"
                    );
                }
            }
        }
    }

    fn apply_ticket_holder_watchdog_plans(
        self: &Arc<Self>,
        plan: &AdmittedWatchdogRepairBody,
        anomaly_ids: &mut Vec<String>,
        woken_orphan_tickets: &mut Vec<String>,
        reported_provider_error_tickets: &mut Vec<String>,
    ) {
        anomaly_ids.extend(plan.unknown_watchdog_anomalies.iter().cloned());

        let mut enqueued_holder_wake = false;
        for batch in &plan.holder_wake_batches {
            if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                target_agent_key: batch.inbox_target.clone(),
                project_id: Some(batch.project_id.clone()),
                category: ha_types::InboxCategory::Watchdog,
                priority: ha_types::InboxPriority::P1,
                title: batch.inbox_title.clone(),
                summary: batch.recovery_directive.clone(),
                source: "framework-monitor".into(),
                dedupe_key: Some(batch.dedupe_key.clone()),
                ref_task_id: None,
                ref_ticket_id: batch.first_ticket_id.clone(),
            }) {
                eprintln!(
                    "[ha-runtime][watchdog] failed to enqueue holder wake inbox for {} ({}): {err}",
                    batch.inbox_target, batch.dedupe_key
                );
            }
            if self.wake_idle_ticket_holder(
                &batch.holder,
                Some(&batch.project_id),
                "ticket_holder_watchdog",
                &batch.recovery_directive,
            ) {
                enqueued_holder_wake = true;
                let mut st = self.write_state();
                for item in &batch.tickets {
                    st.patrol_woken_parents.insert(
                        format!("orphan_ticket:{}", item.ticket_id),
                        item.new_wake_marker.clone(),
                    );
                    woken_orphan_tickets.push(item.ticket_id.clone());
                }
            }
        }
        if enqueued_holder_wake {
            self.drain_queue();
        }

        for esc in &plan.provider_error_escalations {
            self.write_state()
                .patrol_woken_parents
                .insert(esc.err_signature.clone(), "reported".into());
            self.report_provider_error_to_active_ceo(crate::cluster::ProviderErrorReport {
                source_node_id: self.local_node_id(),
                task_id: esc.hit_task_id.clone(),
                task_title: esc.task_title.clone(),
                project_id: Some(esc.project_id.clone()),
                agent_key: esc.holder.clone(),
                provider_id: esc.provider_id.clone(),
                model: esc.model.clone(),
                code: esc.code.clone(),
                message: esc.message.clone(),
                tried_providers: Vec::new(),
                ticket_id: Some(esc.ticket_id.clone()),
                error_sample_path: None,
            });
            reported_provider_error_tickets.push(esc.ticket_id.clone());
        }
    }
}


