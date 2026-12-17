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
            (
                st.tasks.clone(),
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
            let _ = self.send_agent_comm(
                "framework-monitor",
                &p.holder,
                "任务状态异常通知",
                &p.notice,
            );
            if let Some(ref creator) = p.creator_to_notify {
                let _ = self.send_agent_comm(
                    "framework-monitor",
                    creator,
                    "派发任务状态异常通知",
                    &p.notice,
                );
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
            let _ = self.send_agent_comm(
                "framework-monitor",
                &p.target_agent,
                "子任务异常停止/失败通知",
                &p.notice,
            );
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
                let _ = self.send_agent_comm(
                    "framework-monitor",
                    &d.target_agent,
                    "死节点重建通知",
                    &d.notice,
                );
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
                        let _ = tx.send(true);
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
            let _ = self.send_agent_comm(
                "framework-monitor",
                &w.target_agent,
                "子任务已全部结束·自动唤醒",
                &w.continuation_directive,
            );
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
            if r.is_orphan_fallback {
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
                    Some("父任务已关闭或不存在，自动兜底回流给显式 Agent 核查并重派或收口"),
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
                    let wakeup_kind = if r.is_orphan_fallback {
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
        if any_needs_drain {
            self.drain_queue();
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


#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn isolated_runtime(tag: &str) -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ha-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, true), dir)
    }

    /// Regression test: Phase 3 review wakeup MUST NOT overwrite `snap.directive` (which would
    /// invalidate KV-cache prefixes for all historical checkpoints); it must append a `task.input`.
    #[tokio::test]
    async fn review_wakeup_preserves_original_directive_and_appends_task_input() {
        let (rt, dir) = isolated_runtime("review-wakeup-kv");
        let original_directive = "ORIGINAL_STABLE_DIRECTIVE_FOR_KV_CACHE";
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "KV stability test".into(),
                    directive: original_directive.into(),
                    project_id: Some("proj-demo".into()),
                    agent_key: Some("proj-demo:explicit".into()),
                    initial_owner: Some("proj-demo:explicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id.clone();
        {
            let mut st = rt.write_state();
            if let Some(t) = st.tasks.get_mut(&tid) {
                t.status = TaskStatus::ReadyForReview;
                t.stage = Some(TaskStage::ReadyForReview);
                t.current_owner = Some("proj-demo:explicit".into());
            }
        }

        let res = rt.inspect_task_anomalies();
        let woken = res["wokenReviewers"]
            .as_array()
            .expect("wokenReviewers array");
        assert!(
            woken.iter().any(|v| v.as_str() == Some(tid.as_str())),
            "task should be woken for review: {res}"
        );

        let rebuilt = rt
            .store
            .rebuild_task_snapshot(&tid)
            .expect("rebuild snapshot");
        assert_eq!(
            rebuilt.directive, original_directive,
            "review wakeup MUST NOT mutate snap.directive"
        );
        let journal = rt.store.replay(&rt.store.journal_path(&tid));
        assert!(
            journal.iter().any(|e| {
                e.kind == "task.input"
                    && e.data
                        .get("text")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| s.contains("[待验收回执"))
            }),
            "review wakeup must append wakeup notice as append-only task.input"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression test: Phase 2 active-parent wakeup MUST check `patrol_woken_parents` wave
    /// signature and terminal parent status BEFORE inserting into `pending_requeue`, preventing
    /// the 10-second infinite self-restart spin loop.
    #[tokio::test]
    async fn active_parent_with_already_woken_wave_never_requeues_again() {
        let (rt, dir) = isolated_runtime("anti-spin-phase2");
        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Parent wave".into(),
                    directive: "Coordinate children".into(),
                    project_id: Some("proj-demo".into()),
                    agent_key: Some("proj-demo:implicit".into()),
                    initial_owner: Some("proj-demo:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create parent");
        let pid = parent.snapshot.task_id.clone();

        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "Child worker".into(),
                    directive: "Do work".into(),
                    project_id: Some("proj-demo".into()),
                    parent_task_id: Some(pid.clone()),
                    agent_key: Some("proj-demo:implicit".into()),
                    initial_owner: Some("proj-demo:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create child");
        let cid = child.snapshot.task_id.clone();

        {
            let mut st = rt.write_state();
            if let Some(c) = st.tasks.get_mut(&cid) {
                c.status = TaskStatus::Succeeded;
                c.stage = Some(TaskStage::Closed);
            }
            if let Some(p) = st.tasks.get_mut(&pid) {
                p.status = TaskStatus::Running;
            }
            st.active.insert(pid.clone());
        }

        // First anomaly inspection records wave signature and marks pending_requeue once.
        let _ = rt.inspect_task_anomalies();
        assert!(
            rt.read_state().pending_requeue.contains(&pid),
            "first unseen terminal wave should schedule one pending_requeue for active parent"
        );

        // Simulate ActiveTaskGuard consuming pending_requeue while parent stays active on next turn.
        rt.write_state().pending_requeue.remove(&pid);

        // Second inspection with the EXACT SAME child wave MUST NOT re-insert pending_requeue!
        let _ = rt.inspect_task_anomalies();
        assert!(
            !rt.read_state().pending_requeue.contains(&pid),
            "already-woken wave signature MUST NOT re-insert active parent into pending_requeue"
        );

        // A terminal (Succeeded) parent MUST NEVER be inserted into pending_requeue even on a fresh wave.
        {
            let mut st = rt.write_state();
            st.patrol_woken_parents.remove(&pid);
            if let Some(p) = st.tasks.get_mut(&pid) {
                p.status = TaskStatus::Succeeded;
            }
        }
        let _ = rt.inspect_task_anomalies();
        assert!(
            !rt.read_state().pending_requeue.contains(&pid),
            "terminal parent MUST NEVER be inserted into pending_requeue"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn phase4_unhanded_triaged_ticket_without_provider_error_truly_wakes_idle_holder() {
        let (rt, dir) = isolated_runtime("holder-wake-no-err");
        let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(120))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String("tkt-triaged-wake-01".into()));
        data.insert(
            "projectId".into(),
            Value::String(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
        );
        data.insert("kind".into(), Value::String("simple".into()));
        data.insert("title".into(), Value::String("已认领未转交工单".into()));
        data.insert("description".into(), Value::String("无 provider error 应立即真正唤醒持票人".into()));
        data.insert("status".into(), Value::String("triaged".into()));
        data.insert(
            "assigneeAgentKey".into(),
            Value::String(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
        );
        data.insert("fromAgentKey".into(), Value::String("user".into()));
        data.insert("createdAt".into(), Value::String(stale_ts.clone()));
        data.insert("updatedAt".into(), Value::String(stale_ts));
        rt.store
            .append(&rt.tickets_journal_path_for_test(), "ticket.created", data)
            .unwrap();

        let res = rt.inspect_task_anomalies();
        assert!(
            res["wokenOrphanTickets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some("tkt-triaged-wake-01")),
            "triaged ticket held by idle CEO with no provider error must be woken: {res}"
        );
        assert!(
            res["reportedProviderErrorTickets"]
                .as_array()
                .unwrap()
                .is_empty(),
            "no provider error should be reported when none exists: {res}"
        );
        // Must have ACTUALLY scheduled/created a real wakeup task (not just a passive Inbox row!)
        let woke_task = rt.list_tasks(None).into_iter().any(|t| {
            t.snapshot.agent_key.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY)
                && t.snapshot.directive.contains("tkt-triaged-wake-01")
        });
        assert!(
            woke_task,
            "Phase 4 MUST actively wake idle ticket holder via wake_idle_ticket_holder"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn phase4_unhanded_ticket_with_provider_error_reports_to_ceo_without_waking_holder() {
        let (rt, dir) = isolated_runtime("holder-wake-prov-err");
        let ws = rt.create_workspace("err-proj", dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(120))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String("tkt-prov-err-01".into()));
        data.insert("projectId".into(), Value::String(proj_id.clone()));
        data.insert("kind".into(), Value::String("simple".into()));
        data.insert("title".into(), Value::String("因 Provider 故障滞留的工单".into()));
        data.insert("description".into(), Value::String("有 provider error 应上报 CEO 而非空唤醒".into()));
        data.insert("status".into(), Value::String("open".into()));
        data.insert("assigneeAgentKey".into(), Value::String(explicit_key.clone()));
        data.insert("fromAgentKey".into(), Value::String("user".into()));
        data.insert("createdAt".into(), Value::String(stale_ts.clone()));
        data.insert("updatedAt".into(), Value::String(stale_ts));
        rt.store
            .append(&rt.tickets_journal_path_for_test(), "ticket.created", data)
            .unwrap();

        // Record a failed task bound to this ticket with a genuine provider error (`provider.503`)
        let failed = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "failed provider attempt".into(),
                    directive: "handle tkt-prov-err-01".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some("tkt-prov-err-01".into()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        {
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&failed.snapshot.task_id) {
                s.status = TaskStatus::Failed;
                s.error = Some(ha_types::TaskErrorInfo {
                    code: "provider.503".into(),
                    message: "upstream 503 service unavailable".into(),
                    retryable: false,
                });
            }
        }

        let res = rt.inspect_task_anomalies();
        assert!(
            res["reportedProviderErrorTickets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some("tkt-prov-err-01")),
            "ticket blocked by provider error must be reported to Active CEO: {res}"
        );
        assert!(
            res["wokenOrphanTickets"].as_array().unwrap().is_empty(),
            "ticket blocked by provider error must NOT trigger empty holder wakeup: {res}"
        );
        // Second pass must dedupe the identical error report
        let res2 = rt.inspect_task_anomalies();
        assert!(res2["reportedProviderErrorTickets"].as_array().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression test (live deadlock 2026-12-09): Phase 4 ticket holder watchdog MUST NOT
    /// re-acquire `self.state.read()` via `is_provider_circuit_open` while already holding
    /// `self.read_state()`, which deadlocks under Rust's writer-fair RwLock whenever any
    /// concurrent writer contends on `self.state`.
    #[tokio::test]
    async fn inspect_task_anomalies_does_not_deadlock_under_concurrent_writer() {
        let (rt, dir) = isolated_runtime("anomaly-rwlock-no-deadlock");
        let ws = rt.create_workspace("deadlock-proj", dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        {
            let mut st = rt.write_state();
            st.default_provider_id = Some("rcc-responses".into());
        }
        let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut tkt_data = BTreeMap::new();
        tkt_data.insert("ticketId".into(), Value::String("tkt-deadlock-01".into()));
        tkt_data.insert("projectId".into(), Value::String(proj_id.clone()));
        tkt_data.insert("kind".into(), Value::String("simple".into()));
        tkt_data.insert("title".into(), Value::String("orphan ticket with default provider".into()));
        tkt_data.insert("description".into(), Value::String("regression test".into()));
        tkt_data.insert("status".into(), Value::String("open".into()));
        tkt_data.insert("assigneeAgentKey".into(), Value::String(explicit_key.clone()));
        tkt_data.insert("fromAgentKey".into(), Value::String("user".into()));
        tkt_data.insert("createdAt".into(), Value::String(stale_ts.clone()));
        tkt_data.insert("updatedAt".into(), Value::String(stale_ts));
        rt.store
            .append(&rt.tickets_journal_path_for_test(), "ticket.created", tkt_data)
            .unwrap();

        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let rt_w = Arc::clone(&rt);
        let stop_w = Arc::clone(&stop);
        let writer = std::thread::spawn(move || {
            while !stop_w.load(std::sync::atomic::Ordering::Relaxed) {
                let st = rt_w.write_state();
                drop(st);
                std::thread::yield_now();
            }
        });

        let rt_r = Arc::clone(&rt);
        let handle = tokio::task::spawn_blocking(move || {
            for _ in 0..40 {
                let _ = rt_r.inspect_task_anomalies();
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), handle)
            .await
            .expect("inspect_task_anomalies must not deadlock on self.state RwLock")
            .expect("inspect_task_anomalies task join");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = writer.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn persisted_watchdog_woken_state_survives_daemon_restart_without_replay_storm() {
        let dir = std::env::temp_dir().join(format!(
            "ha-watchdog-persist-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        {
            let rt1 = KernelRuntime::new(make_cfg(), true);
            let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(360))
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let mut data = BTreeMap::new();
            data.insert("ticketId".into(), Value::String("tkt-restart-dedupe-01".into()));
            data.insert(
                "projectId".into(),
                Value::String(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
            );
            data.insert("kind".into(), Value::String("simple".into()));
            data.insert("title".into(), Value::String("跨重启去重验证工单".into()));
            data.insert("description".into(), Value::String("重启后冷却期内不得二次唤醒风暴".into()));
            data.insert("status".into(), Value::String("triaged".into()));
            data.insert(
                "assigneeAgentKey".into(),
                Value::String(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
            );
            data.insert("fromAgentKey".into(), Value::String("user".into()));
            data.insert("createdAt".into(), Value::String(stale_ts.clone()));
            data.insert("updatedAt".into(), Value::String(stale_ts));
            rt1.store
                .append(&rt1.tickets_journal_path_for_test(), "ticket.created", data)
                .unwrap();

            let r1 = rt1.inspect_task_anomalies();
            assert_eq!(r1["wokenOrphanTickets"].as_array().unwrap().len(), 1);
            assert!(dir.join("watchdog-woken-state.json").is_file());
        }

        // Simulate daemon restart on the exact same `data_root`: persisted wake cooldown MUST
        // prevent `inspect_task_anomalies` from re-firing duplicate orphan-ticket wakeups!
        let rt2 = KernelRuntime::new(make_cfg(), true);
        let r2 = rt2.inspect_task_anomalies();
        assert!(
            r2["wokenOrphanTickets"].as_array().unwrap().is_empty(),
            "persisted watchdog-woken-state.json must suppress duplicate orphan-ticket wakeup after restart: {r2}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_parent_child_wave_settlement_wakes_parent_after_transition_to_waiting() {
        let (rt, dir) = isolated_runtime("active-parent-wave-wake");
        let parent = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Active parent waiting on wave".into(),
                    directive: "orchestrate".into(),
                    project_id: Some("proj-wave".into()),
                    creator_id: Some("proj-wave:explicit".into()),
                    initial_owner: Some("proj-wave:implicit".into()),
                    agent_key: Some("proj-wave:implicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let pid = parent.task_id.clone();
        let p_jpath = rt.store.journal_path(&pid);
        rt.store
            .append(
                &p_jpath,
                "task.started",
                BTreeMap::from([("holder".into(), Value::String("proj-wave:implicit".into()))]),
            )
            .unwrap();
        let rebuilt_parent = rt.store.rebuild_task_snapshot(&pid).unwrap();
        rt.write_state().tasks.insert(pid.clone(), rebuilt_parent);
        let (guard, _epoch, _rx) = rt.reserve_direct_turn(&pid).unwrap();

        let child = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Settled worker".into(),
                    directive: "work".into(),
                    project_id: Some("proj-wave".into()),
                    parent_task_id: Some(pid.clone()),
                    creator_id: Some("proj-wave:implicit".into()),
                    initial_owner: Some("proj-wave:worker".into()),
                    agent_key: Some("proj-wave:worker".into()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        ha_operators::task_ops::task_close_op(
            &rt.store,
            &child.task_id,
            "proj-wave:implicit",
            &[ha_types::TaskAuthorityRole::Admin],
            "succeeded",
            Some("child done"),
        )
        .unwrap();
        let rebuilt_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        rt.write_state().tasks.insert(child.task_id.clone(), rebuilt_child);

        // Child wave settles WHILE parent is still active in `reserve_direct_turn`.
        let _ = rt.inspect_task_anomalies();
        assert!(rt.read_state().pending_requeue.contains(&pid));

        // Parent finishes its active turn into `TaskStatus::Waiting` (standby awaiting child).
        ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
            &rt.store,
            &pid,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "handed off".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
            Some(TaskStatus::Waiting),
        )
        .unwrap();
        let rebuilt_waiting = rt.store.rebuild_task_snapshot(&pid).unwrap();
        rt.write_state().tasks.insert(pid.clone(), rebuilt_waiting);

        // Dropping ActiveTaskGuard must automatically wake the Waiting parent via Queued!
        drop(guard);
        let after_drop = rt.get_task(&pid).unwrap().snapshot;
        assert_eq!(
            after_drop.status,
            TaskStatus::Queued,
            "Waiting parent must auto-wake to Queued when child wave settled during active turn"
        );
        assert!(rt.read_state().queue.iter().any(|q| q == &pid));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settled_child_wave_with_automatic_successor_skips_when_terminal_leaf_consumed_and_wakes_when_unconsumed() {
        let (rt, dir) = isolated_runtime("wave-auto-successor-leaf");
        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Manager parent".into(),
                    directive: "orchestrate".into(),
                    project_id: Some("proj-wave".into()),
                    creator_id: Some("proj-wave:explicit".into()),
                    initial_owner: Some("proj-wave:explicit".into()),
                    agent_key: Some("proj-wave:explicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let pid = parent.task_id.clone();

        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Intermediate worker".into(),
                    directive: "step 1".into(),
                    project_id: Some("proj-wave".into()),
                    parent_task_id: Some(pid.clone()),
                    creator_id: Some("proj-wave:explicit".into()),
                    initial_owner: Some("proj-wave:implicit".into()),
                    agent_key: Some("proj-wave:implicit".into()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let final_node = rt
            .create_task(
                TaskCreateInput {
                    title: "Final worker".into(),
                    directive: "step 2".into(),
                    project_id: Some("proj-wave".into()),
                    parent_task_id: Some(pid.clone()),
                    creator_id: Some("proj-wave:explicit".into()),
                    initial_owner: Some("proj-wave:implicit".into()),
                    agent_key: Some("proj-wave:implicit".into()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    depends_on: vec![worker.task_id.clone()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        for (tid, summary) in [(&worker.task_id, "step 1 ok"), (&final_node.task_id, "step 2 ok")] {
            ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
                &rt.store,
                tid,
                ha_operators::checkpoint_op::CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: summary.into(),
                    turn_count: 1,
                    compressed: None,
                    recovery_state: None,
                },
                Some(TaskStatus::Succeeded),
            )
            .unwrap();
            let rebuilt = rt.store.rebuild_task_snapshot(tid).unwrap();
            rt.write_state().tasks.insert(tid.clone(), rebuilt);
        }
        let final_ckpt_id = rt
            .get_task(&final_node.task_id)
            .unwrap()
            .snapshot
            .checkpoint
            .unwrap()
            .checkpoint_id;

        // When only the terminal leaf delivered to parent, intermediate worker must NOT trigger a duplicate wake.
        rt.record_task_input_with_event_id(
            &pid,
            "final delivered",
            "proj-wave:implicit",
            None,
            &[],
            false,
            Some(&final_ckpt_id),
        )
        .unwrap();
        let res_consumed = rt.inspect_task_anomalies();
        assert!(
            !res_consumed["wokenParents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(pid.as_str())),
            "parent must not be re-woken when only intermediate DAG node lacks consumed_delivery_ids: {res_consumed}"
        );

        // If a separate terminal leaf settles without delivery to parent, Phase 2 must still wake parent.
        let unconsumed_leaf = rt
            .create_task(
                TaskCreateInput {
                    title: "Unconsumed leaf".into(),
                    directive: "step 3".into(),
                    project_id: Some("proj-wave".into()),
                    parent_task_id: Some(pid.clone()),
                    creator_id: Some("proj-wave:explicit".into()),
                    initial_owner: Some("proj-wave:implicit".into()),
                    agent_key: Some("proj-wave:implicit".into()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        ha_operators::task_ops::task_close_op(
            &rt.store,
            &unconsumed_leaf.task_id,
            "proj-wave:explicit",
            &[ha_types::TaskAuthorityRole::Admin],
            "succeeded",
            Some("step 3 ok"),
        )
        .unwrap();
        let rebuilt_leaf = rt.store.rebuild_task_snapshot(&unconsumed_leaf.task_id).unwrap();
        rt.write_state()
            .tasks
            .insert(unconsumed_leaf.task_id.clone(), rebuilt_leaf);
        let res_unconsumed = rt.inspect_task_anomalies();
        assert!(
            res_unconsumed["wokenParents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(pid.as_str())),
            "parent must still wake when a terminal leaf settled without delivery: {res_unconsumed}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn review_wakeup_delivers_idempotently_to_explicit_main_and_drains_when_idle() {
        let (rt, dir) = isolated_runtime("review-wakeup-explicit-main");
        let explicit = "proj-rev:explicit".to_string();
        let implicit = "proj-rev:implicit".to_string();

        // 1. Create idle shared explicit main session.
        let main = rt
            .create_task(
                TaskCreateInput {
                    title: "Main session".into(),
                    directive: "Handle user goals".into(),
                    project_id: Some("proj-rev".into()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::External,
            )
            .unwrap()
            .snapshot;
        ha_operators::task_ops::task_close_op(
            &rt.store,
            &main.task_id,
            &explicit,
            &[ha_types::TaskAuthorityRole::Admin],
            "succeeded",
            Some("standing by"),
        )
        .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&main.task_id) {
            rt.write_state().tasks.insert(main.task_id.clone(), rebuilt);
        }

        // 2. Create child lead task sitting in ReadyForReview owned by explicit.
        let lead = rt
            .create_task(
                TaskCreateInput {
                    title: "Lead work".into(),
                    directive: "Execute slice".into(),
                    project_id: Some("proj-rev".into()),
                    creator_id: Some(explicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let handed = task_handoff_op(
            &rt.store,
            &lead.task_id,
            &implicit,
            &explicit,
            lead.owner_epoch,
            TaskStage::ReadyForReview,
            Some("done"),
            Some("Delivered"),
        )
        .unwrap();
        rt.write_state().tasks.insert(lead.task_id.clone(), handed.clone());

        // 3. While explicit main session is busy, review wakeup skips WITHOUT burning patrol_woken_parents.
        rt.write_state().active.insert(main.task_id.clone());
        let while_busy = rt.inspect_task_anomalies();
        assert!(
            while_busy["wokenReviewers"].as_array().unwrap().is_empty(),
            "busy explicit owner should defer review wakeup without burning attempt: {while_busy}"
        );
        let sig = format!("review:{}:{}", handed.task_id, handed.owner_epoch);
        assert!(
            !rt.read_state().patrol_woken_parents.contains_key(&sig),
            "busy skip must not mark review signature as woken"
        );

        // 4. Once explicit becomes idle, watchdog delivers attempt 1 with deliveryEventId,
        // records woken marker, and immediately sweeps back cleanly on the next tick.
        rt.write_state().active.remove(&main.task_id);
        let woken_res = rt.inspect_task_anomalies();
        assert!(
            woken_res["wokenReviewers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(handed.task_id.as_str())),
            "idle explicit owner must receive review wakeup: {woken_res}"
        );
        let main_after = rt.store.rebuild_task_snapshot(&main.task_id).unwrap();
        assert!(
            main_after
                .consumed_delivery_ids
                .iter()
                .any(|id| id == &format!("{sig}:1")),
            "explicit main session must record idempotent deliveryEventId {sig}:1"
        );
        // Immediate repeat sweep within cooldown must remain idempotent.
        let repeat = rt.inspect_task_anomalies();
        assert!(repeat["wokenReviewers"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
