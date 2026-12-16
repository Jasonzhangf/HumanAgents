use super::*;
use ha_operators::fsm::{
    evaluate_abnormal_child_alert, evaluate_child_wave_settlement, evaluate_orphan_live_pool_anomaly,
    evaluate_review_wakeup_candidate, evaluate_review_wakeup_route,
    evaluate_ticket_holder_watchdog, format_holder_wake_marker, is_child_status_settled_for_wave,
    is_parent_eligible_for_child_wave_wakeup, is_provider_error, is_ticket_terminal,
    parse_holder_wake_marker, AbnormalChildAlertAction, AbnormalChildAlertFacts,
    ChildWaveSettlementAction, ChildWaveSettlementFacts, OrphanLivePoolAction,
    OrphanLivePoolFacts, ReviewWakeupCandidateAction, ReviewWakeupCandidateFacts,
    ReviewWakeupRouteAction, TicketHolderWatchdogFacts, TicketHolderWatchdogOp,
    ANOMALY_WAVE_FRESHNESS_SECS, HOLDER_WATCHDOG_GRACE_SECS,
};
use ha_types::WatchdogSweepPhase;

const MAX_PATROL_WOKEN_PARENTS: usize = 2_048;

struct ProviderErrHit {
    task_id: String,
    code: String,
    message: String,
    provider_id: String,
    model: String,
}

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
    /// through `S7_WATCHDOG_SWEEP` (`subjects::s7_patrol_telemetry`).
    pub fn inspect_task_anomalies(self: &Arc<Self>) -> Value {
        let admitted = crate::subjects::s7_patrol_telemetry::admit_watchdog_sweep(None, true)
            .expect("S7_WATCHDOG_SWEEP must admit global watchdog anomaly sweep");
        let mut ctx = WatchdogSweepCtx::default();
        for phase in admitted.phase_plan.phases() {
            match phase {
                WatchdogSweepPhase::ReconcileGlobalLedgers => {
                    ctx.reconcile = self.reconcile_global_ticket_and_bug_states();
                }
                WatchdogSweepPhase::SweepMissingLivePoolOrphans => {
                    self.sweep_missing_live_pool_orphans(&mut ctx.anomaly_ids);
                }
                WatchdogSweepPhase::AlertAbnormalChildrenImmediate => {
                    self.alert_abnormal_children_immediate(&mut ctx.anomaly_ids);
                }
                WatchdogSweepPhase::WakeSettledChildWaves => {
                    self.wake_settled_child_waves(&mut ctx.woken_parents);
                }
                WatchdogSweepPhase::WakeReadyForReviewOwners => {
                    self.wake_ready_for_review_owners(&mut ctx.woken_reviewers);
                }
                WatchdogSweepPhase::SweepUnattendedTicketHolders => {
                    self.sweep_unattended_ticket_holders(
                        &mut ctx.anomaly_ids,
                        &mut ctx.woken_orphan_tickets,
                        &mut ctx.reported_provider_error_tickets,
                    );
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

    /// Phase 1 (`ORPHAN_LIVE_POOL_ANOMALY_TABLE`): detect persisted Running/Queued tasks missing
    /// from the live active/queue pool and notify their holder & dispatcher.
    fn sweep_missing_live_pool_orphans(&self, anomaly_ids: &mut Vec<String>) {
        let orphans: Vec<(
            String,
            String,
            String,
            Option<String>,
            String,
            OrphanLivePoolAction,
        )> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter_map(|t| {
                    let holder = t
                        .current_owner
                        .clone()
                        .filter(|o| o != "user")
                        .or_else(|| t.agent_key.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    let sig = format!("anomaly:{}", t.task_id);
                    let action = evaluate_orphan_live_pool_anomaly(OrphanLivePoolFacts {
                        archived: t.archived,
                        is_stage_closed: t.stage == Some(TaskStage::Closed),
                        is_orphan_live_candidate:
                            ha_operators::status_projection_op::classify_task_status(t.status)
                                .is_orphan_live_candidate,
                        in_active_or_queue: st.active.contains(&t.task_id)
                            || st.queue.iter().any(|q| q == &t.task_id),
                        already_notified: st.patrol_woken_parents.contains_key(&sig),
                        has_distinct_creator: t
                            .creator_id
                            .as_deref()
                            .is_some_and(|c| c != holder),
                    });
                    match action {
                        OrphanLivePoolAction::Skip => None,
                        OrphanLivePoolAction::NotifyHolderOnly
                        | OrphanLivePoolAction::NotifyHolderAndCreator => Some((
                            t.task_id.clone(),
                            sig,
                            holder,
                            t.creator_id.clone(),
                            t.title.clone(),
                            action,
                        )),
                    }
                })
                .collect()
        };

        for (tid, sig, holder, creator_opt, title, action) in orphans {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&sig) {
                    continue;
                }
                st.patrol_woken_parents.insert(sig, "notified".into());
            }
            let notice = format!(
                "[任务状态异常通知] 任务「{title}」（{tid}）持久化状态为运行/排队中，但当前不在活跃执行池。请由派发者检查后决定调用 task.resume 恢复或重新派发。"
            );
            let _ = self.send_agent_comm("framework-monitor", &holder, "任务状态异常通知", &notice);
            if action == OrphanLivePoolAction::NotifyHolderAndCreator {
                if let Some(creator) = creator_opt {
                    let _ = self.send_agent_comm(
                        "framework-monitor",
                        &creator,
                        "派发任务状态异常通知",
                        &notice,
                    );
                }
            }
            self.broadcast_update(
                "task.state_anomaly",
                json!({ "taskId": tid, "reason": "missing_from_live_pool" }),
            );
            anomaly_ids.push(tid);
        }
    }

    /// Phase 1.5 (`ABNORMAL_CHILD_ALERT_TABLE` + `DEAD_NODE_DISPOSITION_TABLE`): immediately alert
    /// parent whenever any individual child enters Stopped/Failed and enforce tiered dead-node handling.
    fn alert_abnormal_children_immediate(self: &Arc<Self>, anomaly_ids: &mut Vec<String>) {
        let abnormal_children: Vec<(String, String, String, String, TaskStatus, String)> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter_map(|child| {
                    let parent_pair = child
                        .parent_task_id
                        .as_ref()
                        .and_then(|pid| st.tasks.get(pid).map(|p| (pid, p)));
                    let has_open_parent = parent_pair
                        .is_some_and(|(_, p)| !p.archived && p.stage != Some(TaskStage::Closed));
                    let sig = format!("child-abnormal:{}:{:?}", child.task_id, child.status);
                    let action = evaluate_abnormal_child_alert(AbnormalChildAlertFacts {
                        child_archived: child.archived,
                        is_abnormal_child_status:
                            ha_operators::status_projection_op::classify_task_status(child.status)
                                .is_abnormal_child_alert,
                        has_open_parent,
                        already_notified: st.patrol_woken_parents.contains_key(&sig),
                    });
                    if action != AbnormalChildAlertAction::AlertParentImmediate {
                        return None;
                    }
                    let (pid, parent) = parent_pair?;
                    let target_agent = parent
                        .current_owner
                        .clone()
                        .or_else(|| parent.agent_key.clone())
                        .filter(|a| a != "user")
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((
                        child.task_id.clone(),
                        pid.clone(),
                        sig,
                        target_agent,
                        child.status,
                        child.title.clone(),
                    ))
                })
                .collect()
        };

        for (cid, pid, sig, target_agent, status, title) in abnormal_children {
            {
                let mut st = self.write_state();
                if st.patrol_woken_parents.contains_key(&sig) {
                    continue;
                }
                st.patrol_woken_parents.insert(sig, "notified".into());
            }
            let st_label = ha_operators::status_projection_op::classify_task_status(status)
                .abnormal_child_label_zh
                .unwrap_or("已失败");
            let notice = format!(
                "[子任务异常通知 · 无需巡航] 子任务「{title}」（{cid}）已变为「{st_label}」。请父任务（{pid}）立即检查并决定调用 task.resume 恢复、重派替代子任务，或将其收口。"
            );
            let _ = self.send_agent_comm(
                "framework-monitor",
                &target_agent,
                "子任务异常停止/失败通知",
                &notice,
            );
            self.broadcast_update(
                "task.child_abnormal",
                json!({ "childTaskId": cid, "parentTaskId": pid, "status": status, "targetAgent": target_agent }),
            );
            anomaly_ids.push(cid);
        }
        self.manage_dead_nodes_tiered(anomaly_ids);
        self.reap_orphan_terminal_nodes(anomaly_ids);
    }

    /// Tiered dead-node management driven by `DEAD_NODE_DISPOSITION_TABLE`:
    /// - Dead child under a live parent -> wake dispatcher/parent once for rebuild.
    /// - Orphan dead node (parent missing, none, or terminated) -> force-kill & close cleanly.
    fn manage_dead_nodes_tiered(self: &Arc<Self>, anomaly_ids: &mut Vec<String>) {
        use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
        use ha_operators::dag_sched_op::{
            evaluate_dead_node_disposition, DeadNodeDispositionAction, DeadNodeDispositionFacts,
        };
        use ha_operators::project_center_op::{
            evaluate_task_upstream_deps_shared, has_terminated_ancestor,
            is_upstream_dependency_failure_error_code,
        };

        let decisions: Vec<(
            TaskSnapshot,
            DeadNodeDispositionAction,
            Option<(String, String)>,
            Vec<String>,
            String,
        )> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter_map(|t| {
                    let live_parent = t
                        .parent_task_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .and_then(|pid| st.tasks.get(pid))
                        .filter(|p| {
                            !p.archived
                                && p.stage != Some(TaskStage::Closed)
                                && !matches!(p.status, TaskStatus::Failed | TaskStatus::Stopped)
                                && !has_terminated_ancestor(p, &st.tasks)
                        });
                    let has_live_parent = live_parent.is_some();
                    let eval = evaluate_task_upstream_deps_shared(t, &st.tasks, false, false);
                    let is_upstream_dep_failure = t.status == TaskStatus::Failed
                        && t.error
                            .as_ref()
                            .is_some_and(|e| is_upstream_dependency_failure_error_code(&e.code));
                    let is_dead_node = eval.dead_producer || (!has_live_parent && is_upstream_dep_failure);
                    let sig = format!("dead-node-rebuild:{}", t.task_id);
                    let dispatcher_already_notified = st.patrol_woken_parents.contains_key(&sig);
                    let action = evaluate_dead_node_disposition(DeadNodeDispositionFacts {
                        is_dead_node,
                        has_live_parent,
                        dispatcher_already_notified,
                    })
                    .ok()?;
                    match action {
                        DeadNodeDispositionAction::Ignore => None,
                        DeadNodeDispositionAction::NotifyDispatcherForRebuild => {
                            let parent = live_parent?;
                            let target_agent = parent
                                .current_owner
                                .clone()
                                .or_else(|| parent.agent_key.clone())
                                .filter(|a| a != "user")
                                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                            Some((
                                t.clone(),
                                action,
                                Some((parent.task_id.clone(), target_agent)),
                                eval.dead_dep_ids,
                                sig,
                            ))
                        }
                        DeadNodeDispositionAction::ForceKillOrphanDeadNode => Some((
                            t.clone(),
                            action,
                            None,
                            eval.dead_dep_ids,
                            sig,
                        )),
                    }
                })
                .collect()
        };

        for (snap, action, parent_info, dead_dep_ids, sig) in decisions {
            let tid = snap.task_id.clone();
            match action {
                DeadNodeDispositionAction::Ignore => {}
                DeadNodeDispositionAction::NotifyDispatcherForRebuild => {
                    let Some((pid, target_agent)) = parent_info else {
                        continue;
                    };
                    {
                        let mut st = self.write_state();
                        if st.patrol_woken_parents.contains_key(&sig) {
                            continue;
                        }
                        st.patrol_woken_parents.insert(sig.clone(), "notified".into());
                    }
                    let deps_desc = if dead_dep_ids.is_empty() {
                        "前置依赖已失效".to_string()
                    } else {
                        dead_dep_ids.join(", ")
                    };
                    let notice = format!(
                        "[死节点重建通知] 框架侦测到死节点「{}」（{tid}），失效前置依赖：[{deps_desc}]。请派发者任务（{pid}）立即检查并按当前最新事实实时重建（rebuild）替代任务。",
                        snap.title
                    );
                    if self
                        .wake_task_with_correlated_input(
                            &pid,
                            &notice,
                            "dead_node_rebuild",
                            Some("侦测到死节点，通知派发者重建"),
                            "framework-monitor",
                            Some(&sig),
                        )
                        .is_err()
                    {
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &target_agent,
                            "死节点重建通知",
                            &notice,
                        );
                    }
                    self.broadcast_update(
                        "task.child_abnormal",
                        json!({
                            "childTaskId": tid,
                            "parentTaskId": pid,
                            "status": snap.status,
                            "targetAgent": target_agent,
                            "deadNodeRebuild": true,
                            "deadDeps": dead_dep_ids,
                        }),
                    );
                    anomaly_ids.push(tid);
                }
                DeadNodeDispositionAction::ForceKillOrphanDeadNode => {
                    let summary = "死节点父任务不存在或已终结，框架强制终止并收口";
                    let close_outcome = match snap.status {
                        TaskStatus::Failed => "failed",
                        TaskStatus::Succeeded => "succeeded",
                        _ => "stopped",
                    };
                    if !snap.status.is_terminal() {
                        if let Err(err) = commit_checkpoint(
                            &self.store,
                            &tid,
                            CommitCheckpointInput {
                                outcome: "stopped".into(),
                                summary: summary.to_string(),
                                turn_count: snap.turn_count,
                                compressed: Some(ha_types::CompressedCheckpoint {
                                    summary: summary.to_string(),
                                    purpose: Some(snap.title.clone()),
                                    process: Some("死节点父任务不存在，强制收口".into()),
                                    result: Some(summary.to_string()),
                                    key_facts: Vec::new(),
                                    artifacts: Vec::new(),
                                    file_changes: Vec::new(),
                                }),
                                recovery_state: None,
                            },
                        ) {
                            eprintln!(
                                "ERROR: could not persist forced dead-node checkpoint for task {tid}; preserving queue state for recovery: {err}"
                            );
                            continue;
                        }
                    }
                    match ha_operators::task_ops::task_close_op(
                        &self.store,
                        &tid,
                        "admin",
                        &[],
                        close_outcome,
                        Some(summary),
                    ) {
                        Ok(closed) => {
                            let abort_tx = {
                                let mut st = self.write_state();
                                st.tasks.insert(tid.clone(), closed);
                                st.queue.retain(|id| id != &tid);
                                st.pending_requeue.remove(&tid);
                                Self::cancel_coalesced_notification_wake_in_state(&mut st, &tid);
                                st.active.remove(&tid);
                                st.abort_txs.remove(&tid)
                            };
                            if let Some(tx) = abort_tx {
                                let _ = tx.send(true);
                            }
                            self.broadcast_update(
                                "task.updated",
                                json!({
                                    "taskId": tid,
                                    "closed": true,
                                    "outcome": close_outcome,
                                    "forcedDeadNodeKill": true,
                                }),
                            );
                            anomaly_ids.push(tid);
                        }
                        Err(err) => {
                            eprintln!(
                                "ERROR: could not persist forced dead-node close for task {tid}; preserving queue state for recovery: {err}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Orphan terminal node cleanup driven by `ORPHAN_TERMINAL_CLEANUP_TABLE`:
    /// - Failed/stopped or unreviewed child whose parent/ancestor is missing or terminated, and
    ///   that has no live children or downstream dependents -> close cleanly so stale alerts never pile up.
    /// - Stale failed/stopped root past grace period (`ORPHAN_ROOT_TERMINAL_GRACE_SECS`) with no live
    ///   children or downstream dependents -> close cleanly.
    fn reap_orphan_terminal_nodes(self: &Arc<Self>, anomaly_ids: &mut Vec<String>) {
        use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
        use ha_operators::dag_sched_op::{
            evaluate_orphan_terminal_cleanup, OrphanTerminalCleanupAction,
            OrphanTerminalCleanupFacts, ORPHAN_ROOT_TERMINAL_GRACE_SECS,
        };
        use ha_operators::project_center_op::has_terminated_ancestor;
        use std::collections::HashSet;

        let now = chrono::Utc::now();
        let is_past_grace = |ts_str: &str| {
            chrono::DateTime::parse_from_rfc3339(ts_str)
                .ok()
                .is_some_and(|ts| {
                    (now - ts.with_timezone(&chrono::Utc)).num_seconds()
                        >= ORPHAN_ROOT_TERMINAL_GRACE_SECS
                })
        };

        let candidates: Vec<TaskSnapshot> = {
            let st = self.read_state();
            let mut live_parents_with_live_children: HashSet<String> = HashSet::new();
            let mut live_downstream_targets: HashSet<String> = HashSet::new();
            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) {
                    continue;
                }
                if matches!(
                    t.status,
                    TaskStatus::Created
                        | TaskStatus::Queued
                        | TaskStatus::Running
                        | TaskStatus::Waiting
                        | TaskStatus::Blocked
                ) {
                    if let Some(pid) = t
                        .parent_task_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        live_parents_with_live_children.insert(pid.to_string());
                    }
                }
                if !matches!(t.status, TaskStatus::Failed | TaskStatus::Stopped)
                    && !has_terminated_ancestor(t, &st.tasks)
                {
                    for dep_id in &t.depends_on {
                        live_downstream_targets.insert(dep_id.clone());
                    }
                }
            }

            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    let parent_id = t
                        .parent_task_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let has_parent_id = parent_id.is_some();
                    let has_live_parent = parent_id
                        .and_then(|pid| st.tasks.get(pid))
                        .is_some_and(|p| {
                            !p.archived
                                && p.stage != Some(TaskStage::Closed)
                                && !matches!(p.status, TaskStatus::Failed | TaskStatus::Stopped)
                                && !has_terminated_ancestor(p, &st.tasks)
                                && (p.status != TaskStatus::Succeeded
                                    || live_parents_with_live_children.contains(&p.task_id)
                                    || !is_past_grace(&p.updated_at))
                        });
                    let facts = OrphanTerminalCleanupFacts {
                        is_unclosed_failed_or_stopped: matches!(
                            t.status,
                            TaskStatus::Failed | TaskStatus::Stopped
                        ),
                        is_unclosed_ready_for_review_child: has_parent_id
                            && matches!(t.status, TaskStatus::ReadyForReview | TaskStatus::Succeeded),
                        has_parent_id,
                        has_live_parent,
                        has_live_downstream_dependent: live_downstream_targets.contains(&t.task_id),
                        has_live_children: live_parents_with_live_children.contains(&t.task_id),
                        is_stale_past_grace: is_past_grace(&t.updated_at),
                        has_pending_human_gate: t.pending_ask.is_some()
                            || t.pending_approval.as_ref().is_some_and(|ap| ap.requires_human),
                        is_shared_main_session: Self::is_shared_main_session_task(t),
                    };
                    evaluate_orphan_terminal_cleanup(facts)
                        .is_ok_and(|act| act == OrphanTerminalCleanupAction::AutoCloseOrphan)
                })
                .cloned()
                .collect()
        };

        for snap in candidates {
            let tid = snap.task_id.clone();
            let close_outcome = match snap.status {
                TaskStatus::Failed => "failed",
                _ => "stopped",
            };
            let summary = "无存活父任务且无下游依赖的孤儿终态任务，看门狗自动收口";
            if !snap.status.is_terminal() {
                if let Err(err) = commit_checkpoint(
                    &self.store,
                    &tid,
                    CommitCheckpointInput {
                        outcome: "stopped".into(),
                        summary: summary.to_string(),
                        turn_count: snap.turn_count,
                        compressed: Some(ha_types::CompressedCheckpoint {
                            summary: summary.to_string(),
                            purpose: Some(snap.title.clone()),
                            process: Some("孤儿终态任务自动收口".into()),
                            result: Some(summary.to_string()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: Vec::new(),
                        }),
                        recovery_state: None,
                    },
                ) {
                    eprintln!(
                        "ERROR: could not persist orphan-terminal checkpoint for task {tid}; skipping auto-close: {err}"
                    );
                    continue;
                }
            }
            match ha_operators::task_ops::task_close_op(
                &self.store,
                &tid,
                "admin",
                &[],
                close_outcome,
                Some(summary),
            ) {
                Ok(closed) => {
                    let abort_tx = {
                        let mut st = self.write_state();
                        st.tasks.insert(tid.clone(), closed);
                        st.queue.retain(|id| id != &tid);
                        st.pending_requeue.remove(&tid);
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, &tid);
                        st.active.remove(&tid);
                        st.abort_txs.remove(&tid)
                    };
                    if let Some(tx) = abort_tx {
                        let _ = tx.send(true);
                    }
                    self.broadcast_update(
                        "task.updated",
                        json!({
                            "taskId": tid,
                            "closed": true,
                            "outcome": close_outcome,
                            "orphanTerminalAutoClosed": true,
                        }),
                    );
                    anomaly_ids.push(tid);
                }
                Err(err) => {
                    eprintln!(
                        "ERROR: could not persist orphan-terminal auto-close for task {tid}: {err}"
                    );
                }
            }
        }
    }

    fn format_child_wave_continuation_directive(
        parent: &TaskSnapshot,
        kids: &[TaskSnapshot],
    ) -> (usize, usize, String) {
        let ok_cnt = kids
            .iter()
            .filter(|k| {
                ha_operators::status_projection_op::classify_task_status(k.status)
                    .is_child_wave_success
            })
            .count();
        let fail_cnt = kids.len() - ok_cnt;
        let child_lines: Vec<String> = kids
            .iter()
            .map(|k| {
                let sum: String = k
                    .checkpoint
                    .as_ref()
                    .map(|c| c.summary.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(260)
                    .collect();
                format!("- {} ({:?}): {} — {}", k.task_id, k.status, k.title, sum)
            })
            .collect();
        let continuation_directive = format!(
            "[子任务回执回收 · 自动唤醒继续推进]
父任务「{}」（{}）派发的全部 {} 个子任务已全部结束（成功 {} / 异常 {}）：
{}

请立即：
1. 按需调用 checkpoint.read 核对关键子任务细节；
2. 调用 plan.update 勾选已完成步骤并更新后续计划；
3. 若仍有未完成缺口或下一波并发任务请继续派发，若目标已全部收口则调用 turn.end 输出最终交付结论。",
            parent.title,
            parent.task_id,
            kids.len(),
            ok_cnt,
            fail_cnt,
            child_lines.join("
")
        );
        (ok_cnt, fail_cnt, continuation_directive)
    }

    /// Phase 2 (`CHILD_WAVE_SETTLEMENT_TABLE`): wake parents whose dispatched child wave has
    /// completely settled once per wave signature.
    fn wake_settled_child_waves(self: &Arc<Self>, woken_parents: &mut Vec<String>) {
        let mut active_requeue_parents: Vec<(TaskSnapshot, Vec<TaskSnapshot>, String)> = Vec::new();
        let parent_candidates: Vec<(TaskSnapshot, Vec<TaskSnapshot>, String)> = {
            let st = self.read_state();
            let mut by_parent: HashMap<String, Vec<TaskSnapshot>> = HashMap::new();
            for t in st.tasks.values() {
                if !t.archived {
                    if let Some(pid) = t.parent_task_id.as_ref() {
                        by_parent.entry(pid.clone()).or_default().push(t.clone());
                    }
                }
            }
            let now_utc = chrono::Utc::now();
            let mut out = Vec::new();
            for (pid, mut kids) in by_parent {
                let Some(parent) = st.tasks.get(&pid) else {
                    continue;
                };
                let parent_eligible = is_parent_eligible_for_child_wave_wakeup(
                    parent.archived,
                    parent.stage,
                    parent.status,
                );
                let all_children_settled =
                    !kids.is_empty() && kids.iter().all(|k| is_child_status_settled_for_wave(k.status));
                let newest_child_ts = kids
                    .iter()
                    .map(|k| k.updated_at.as_str())
                    .max()
                    .unwrap_or("");
                let within_freshness_window = chrono::DateTime::parse_from_rfc3339(newest_child_ts)
                    .map(|parsed_ts| {
                        (now_utc - parsed_ts.with_timezone(&chrono::Utc)).num_seconds()
                            <= ANOMALY_WAVE_FRESHNESS_SECS
                    })
                    .unwrap_or(true);
                kids.sort_by(|a, b| a.task_id.cmp(&b.task_id));
                let sig = kids
                    .iter()
                    .map(|k| format!("{}:{:?}:{}", k.task_id, k.status, k.owner_epoch))
                    .collect::<Vec<_>>()
                    .join("|");
                let child_delivery_consumed = |k: &TaskSnapshot| {
                    k.checkpoint.as_ref().is_some_and(|c| {
                        !c.checkpoint_id.is_empty()
                            && parent
                                .consumed_delivery_ids
                                .iter()
                                .any(|id| id == &c.checkpoint_id)
                    })
                };
                // Intermediate nodes whose delivery is consumed by a satisfied sibling successor
                // in the same DAG wave (`TASK_OUTCOME_NOTIFICATION_TABLE` -> `None`) never send a
                // checkpoint to the parent; only terminal-wave leaves must appear in
                // `parent.consumed_delivery_ids`.
                let child_consumed_by_automatic_successor = |k: &TaskSnapshot| {
                    let bucket = ha_operators::fsm::TaskOutcomeStatusBucket::classify(
                        k.status,
                        k.stage == Some(TaskStage::Closed),
                    );
                    let has_automatic_successor = bucket
                        == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                        && kids.iter().any(|candidate| {
                            !candidate.archived
                                && candidate.task_id != k.task_id
                                && candidate
                                    .depends_on
                                    .iter()
                                    .any(|dependency| dependency == &k.task_id)
                                && ha_operators::dag_sched_op::dependency_edge_readiness(
                                    k,
                                    candidate
                                        .dependency_requirements
                                        .get(&k.task_id)
                                        .copied()
                                        .unwrap_or_default(),
                                ) == ha_operators::dag_sched_op::DependencyReadiness::Satisfied
                        });
                    ha_operators::fsm::evaluate_task_outcome_notification_table(
                        ha_operators::fsm::TaskOutcomeNotifyFacts {
                            is_user_facing_role: false,
                            is_delegated_child: true,
                            is_background_internal: false,
                            status_bucket: bucket,
                            requires_manager_acceptance: k.requires_manager_acceptance,
                            is_reviewer: k.subagent_role == Some(ha_types::SubagentRole::Reviewer),
                            has_automatic_successor,
                        },
                    ) == ha_operators::fsm::TaskOutcomeNotifyAction::None
                };
                let leaf_kids: Vec<&TaskSnapshot> = kids
                    .iter()
                    .filter(|k| !child_consumed_by_automatic_successor(k))
                    .collect();
                let all_deliveries_already_consumed =
                    !leaf_kids.is_empty() && leaf_kids.iter().all(|k| child_delivery_consumed(k));
                let action = evaluate_child_wave_settlement(ChildWaveSettlementFacts {
                    parent_eligible,
                    all_children_settled,
                    within_freshness_window,
                    wave_already_woken: st.patrol_woken_parents.get(&pid).map(String::as_str)
                        == Some(sig.as_str())
                        || all_deliveries_already_consumed,
                    parent_in_active: st.active.contains(&pid),
                    parent_in_queue: st.queue.iter().any(|q| q == &pid),
                });
                match action {
                    ChildWaveSettlementAction::Skip => {}
                    ChildWaveSettlementAction::ScheduleActivePendingRequeue => {
                        active_requeue_parents.push((parent.clone(), kids, sig));
                    }
                    ChildWaveSettlementAction::WakeAndEnqueueParent => {
                        out.push((parent.clone(), kids, sig));
                    }
                }
            }
            out
        };

        for (parent, kids, sig) in active_requeue_parents {
            let pid = parent.task_id.clone();
            let (_, _, continuation_directive) =
                Self::format_child_wave_continuation_directive(&parent, &kids);
            let event_id = format!("child-wave:{pid}:{sig}");
            if self
                .record_task_input_with_event_id(
                    &pid,
                    &continuation_directive,
                    "framework-monitor",
                    None,
                    &[],
                    false,
                    Some(&event_id),
                )
                .is_err()
            {
                continue;
            }
            let finished_while_writing = {
                let mut st = self.write_state();
                st.patrol_woken_parents.insert(pid.clone(), sig);
                if st.active.contains(&pid) {
                    st.pending_requeue.insert(pid.clone());
                    false
                } else {
                    true
                }
            };
            if finished_while_writing {
                let _ = self.enqueue(&pid);
                woken_parents.push(pid);
            }
        }

        for (parent, kids, sig) in parent_candidates {
            self.write_state()
                .patrol_woken_parents
                .insert(parent.task_id.clone(), sig.clone());
            let (ok_cnt, fail_cnt, continuation_directive) =
                Self::format_child_wave_continuation_directive(&parent, &kids);
            let mut wm = BTreeMap::new();
            wm.insert("signature".into(), Value::String(sig));
            wm.insert("childCount".into(), Value::from(kids.len() as u64));
            wm.insert("succeededCount".into(), Value::from(ok_cnt as u64));
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.patrol_wakeup",
                wm,
            );
            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(continuation_directive.clone()));
            inp.insert("source".into(), Value::String("framework-monitor".into()));
            let _ = self
                .store
                .append(&self.store.journal_path(&parent.task_id), "task.input", inp);
            let mut upd = BTreeMap::new();
            upd.insert("stage".into(), Value::String("executing".into()));
            upd.insert(
                "progressNote".into(),
                Value::String(format!(
                    "已回收 {}/{} 个子任务回执，正在唤醒继续推进",
                    ok_cnt,
                    kids.len()
                )),
            );
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.updated",
                upd,
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&parent.task_id) {
                self.write_state()
                    .tasks
                    .insert(parent.task_id.clone(), rebuilt);
            }
            let target_agent = parent
                .current_owner
                .clone()
                .or_else(|| parent.agent_key.clone())
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            let _ = self.send_agent_comm(
                "framework-monitor",
                &target_agent,
                "子任务已全部结束·自动唤醒",
                &continuation_directive,
            );
            let human_items: Vec<Value> = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(220)
                        .collect();
                    let status_str =
                        ha_operators::status_projection_op::classify_task_status(k.status)
                            .child_wave_outcome_str;
                    json!({
                        "taskId": k.task_id,
                        "title": k.title,
                        "status": status_str,
                        "summary": sum,
                        "agentKey": k.current_owner.as_deref().or(k.agent_key.as_deref()).unwrap_or(""),
                    })
                })
                .collect();
            let card_status = if fail_cnt > 0 { "failed" } else { "succeeded" };
            let human_summary = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(220)
                        .collect();
                    format!("- {}：{}", k.title, sum)
                })
                .collect::<Vec<_>>()
                .join("
");
            let event_card = json!({
                "kind": "subtask_receipt",
                "status": card_status,
                "sourceAgent": kids.first().and_then(|k| k.current_owner.as_deref().or(k.agent_key.as_deref())).unwrap_or("implicit"),
                "taskId": parent.task_id,
                "taskTitle": parent.title,
                "projectId": parent.project_id,
                "projectDone": false,
                "succeededCount": ok_cnt,
                "failedCount": fail_cnt,
                "items": human_items,
                "summary": human_summary,
            });
            self.append_human_event_chat(
                &target_agent,
                Some(&parent.task_id),
                event_card,
                &human_summary,
            );
            self.broadcast_update(
                "patrol.wakeup",
                json!({
                    "parentTaskId": parent.task_id,
                    "targetAgent": target_agent,
                    "childCount": kids.len(),
                    "succeededCount": ok_cnt,
                    "failedCount": fail_cnt,
                }),
            );
            let _ = self.enqueue(&parent.task_id);
            woken_parents.push(parent.task_id);
        }
    }

    /// Phase 3 (`REVIEW_WAKEUP_CANDIDATE_TABLE` + `REVIEW_WAKEUP_ROUTING_TABLE`): wake user-facing
    /// owner or hand off orphan ReadyForReview child to the project's registered Explicit hub.
    fn wake_ready_for_review_owners(self: &Arc<Self>, woken_reviewers: &mut Vec<String>) {
        let review_candidates: Vec<(TaskSnapshot, String, String, bool)> = {
            let st = self.read_state();
            let now_utc = chrono::Utc::now();
            st.tasks
                .values()
                .filter_map(|t| {
                    let parent_cannot_wake = match t.parent_task_id.as_deref() {
                        None => true,
                        Some(pid) => st
                            .tasks
                            .get(pid)
                            .map(|p| {
                                p.archived
                                    || p.stage == Some(TaskStage::Closed)
                                    || ha_operators::status_projection_op::classify_task_status(
                                        p.status,
                                    )
                                    .is_parent_terminal_for_review
                            })
                            .unwrap_or(true),
                    };
                    let eligible_orphan_review_status = !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && ha_operators::status_projection_op::classify_task_status(t.status)
                            .is_orphan_review_candidate;
                    let in_active_or_queue = st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id);
                    let raw_owner = t.current_owner.as_deref().unwrap_or("");
                    let owner_is_user_facing = matches!(
                        ConsoleAgentRole::from_agent_key(raw_owner),
                        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                    );
                    let within_freshness_window =
                        chrono::DateTime::parse_from_rfc3339(&t.updated_at)
                            .map(|parsed_ts| {
                                (now_utc - parsed_ts.with_timezone(&chrono::Utc)).num_seconds()
                                    <= ANOMALY_WAVE_FRESHNESS_SECS
                            })
                            .unwrap_or(true);
                    let sig = format!("review:{}:{}", t.task_id, t.owner_epoch);
                    let action = evaluate_review_wakeup_candidate(ReviewWakeupCandidateFacts {
                        eligible_orphan_review_status,
                        parent_cannot_wake,
                        in_active_or_queue,
                        owner_is_user_facing,
                        is_top_level_empty_owner: t.parent_task_id.is_none()
                            && raw_owner.is_empty(),
                        within_freshness_window,
                        already_woken_for_epoch: st.patrol_woken_parents.contains_key(&sig),
                    });
                    match action {
                        ReviewWakeupCandidateAction::Skip => None,
                        ReviewWakeupCandidateAction::WakeDirectExplicitOwner => {
                            Some((t.clone(), raw_owner.to_string(), sig, false))
                        }
                        ReviewWakeupCandidateAction::HandoffAndWakeFallbackExplicitHub => {
                            Some((t.clone(), raw_owner.to_string(), sig, true))
                        }
                    }
                })
                .collect()
        };

        for (task, raw_owner, sig, is_orphan_fallback) in review_candidates {
            self.write_state()
                .patrol_woken_parents
                .insert(sig.clone(), "woken".into());
            let owner = if is_orphan_fallback {
                let fallback_hub = self.resolve_registered_explicit_hub(&task);
                if let Ok(handed) = task_handoff_op(
                    &self.store,
                    &task.task_id,
                    if raw_owner.is_empty() {
                        "framework-monitor"
                    } else {
                        &raw_owner
                    },
                    &fallback_hub,
                    task.owner_epoch,
                    TaskStage::ReadyForReview,
                    Some("orphan_subagent_fallback_to_explicit"),
                    Some("父任务已关闭或不存在，自动兜底回流给显式 Agent 核查并重派或收口"),
                ) {
                    self.write_state().tasks.insert(task.task_id.clone(), handed);
                }
                fallback_hub
            } else {
                raw_owner.clone()
            };
            let last_summary = task
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .unwrap_or("子执行已交回结果");
            let review_directive = if is_orphan_fallback {
                format!(
                    "[孤儿任务兜底 · 回流显式 Agent]
子任务「{}」（{}）的父任务已关闭或不存在，原接收方（{}）未承接，框架已自动兜底回流给你（{}）。
最新交回摘要：{}

请立即核查并处理：
1. 若该孤儿任务仍有未完成工作，请立即重新派发给本项目隐式 Agent（ticket.create / task.create）继续执行；
2. 若目标已全部达成或已作废，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；
3. 若确实需要用户拍板，调用 ask.user(question=\"...\", options=[...])。",
                    task.title, task.task_id, raw_owner, owner, last_summary, task.task_id
                )
            } else {
                format!(
                    "[待验收回执 · 自动唤醒发起人汇报与收口]
任务「{}」（{}）执行已完成并将责任交回给你（{}），当前处于待验收状态。
最新交回摘要：{}

请立即完成收口：
1. 向用户清晰汇报已完成的结果、关键产物与状态变化；
2. 若目标已完全达成且无需用户额外确认，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；
3. 若需要用户验收、确认或选择下一步，必须调用 ask.user(question=\"...\", options=[\"确认验收并关闭\", \"需要补充修改\", ...]) 向用户呈现清晰可点击的选项，严禁静默停在待验收状态。",
                    task.title, task.task_id, owner, last_summary, task.task_id
                )
            };
            let mut wm = BTreeMap::new();
            wm.insert("signature".into(), Value::String(sig));
            wm.insert("owner".into(), Value::String(owner.clone()));
            let _ = self.store.append(
                &self.store.journal_path(&task.task_id),
                "task.review_wakeup",
                wm,
            );
            let mut upd = BTreeMap::new();
            upd.insert(
                "progressNote".into(),
                Value::String("已唤醒发起人向用户汇报并验收收口".into()),
            );
            let _ = self
                .store
                .append(&self.store.journal_path(&task.task_id), "task.updated", upd);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&task.task_id) {
                self.write_state().tasks.insert(task.task_id.clone(), rebuilt);
            }
            self.broadcast_update(
                "task.review_wakeup",
                json!({ "taskId": task.task_id, "owner": owner, "orphanFallback": is_orphan_fallback }),
            );
            let runtime_holder = ha_operators::fsm::effective_execution_holder(&task);
            match evaluate_review_wakeup_route(runtime_holder, &owner) {
                ReviewWakeupRouteAction::EnqueueTaskDirectly => {
                    let _ = self.record_task_input(
                        &task.task_id,
                        &review_directive,
                        "framework_review_wakeup",
                        None,
                        &[],
                        false,
                    );
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(&task.task_id) {
                        self.write_state().tasks.insert(task.task_id.clone(), rebuilt);
                    }
                    let _ = self.enqueue(&task.task_id);
                }
                ReviewWakeupRouteAction::WakeTargetOwnerRuntime => {
                    let wakeup_kind = if is_orphan_fallback {
                        "orphan_review_wakeup"
                    } else {
                        "review_wakeup"
                    };
                    let _ = self.wake_idle_ticket_holder(
                        &owner,
                        task.project_id.as_deref(),
                        wakeup_kind,
                        &review_directive,
                    );
                }
            }
            woken_reviewers.push(task.task_id);
        }
    }

    /// Phase 4 (`TicketHolderWatchdog`): consolidated wakeup of idle ticket holders or direct
    /// escalation of provider errors to Active CEO.
    fn sweep_unattended_ticket_holders(
        self: &Arc<Self>,
        anomaly_ids: &mut Vec<String>,
        woken_orphan_tickets: &mut Vec<String>,
        reported_provider_error_tickets: &mut Vec<String>,
    ) {
        let (auto_dispatch_enabled_projs, startup_gate_paused, default_provider_id) = {
            let st = self.read_state();
            let auto_projs: std::collections::HashSet<String> = st
                .workspaces
                .workspaces
                .iter()
                .flat_map(|w| w.projects.iter())
                .filter(|p| p.auto_dispatch_bugs_enabled)
                .map(|p| p.id.clone())
                .collect();
            (
                auto_projs,
                st.startup_inference_gate.paused,
                self.config.default_provider_id.clone(),
            )
        };
        let now_utc = chrono::Utc::now();
        let now_secs = now_utc.timestamp();
        let all_tickets = self.list_structured_tickets(None);
        let active_parent_ticket_ids: std::collections::HashSet<String> = all_tickets
            .iter()
            .filter(|c| !is_ticket_terminal(c.status))
            .filter_map(|c| c.parent_ticket_id.clone())
            .collect();
        let candidate_tickets: Vec<ha_types::TicketRecord> = all_tickets
            .into_iter()
            .filter(|t| {
                !is_ticket_terminal(t.status)
                    && !active_parent_ticket_ids.contains(&t.ticket_id)
                    && (t.bug_ids.is_empty() || !auto_dispatch_enabled_projs.contains(&t.project_id))
            })
            .collect();

        let mut wake_grouped_by_holder: BTreeMap<
            String,
            (String, Vec<(ha_types::TicketRecord, u8)>),
        > = BTreeMap::new();
        let mut report_provider_hits: Vec<(ha_types::TicketRecord, String, ProviderErrHit)> =
            Vec::new();

        for tkt in candidate_tickets {
            let has_live_linked_task = tkt.linked_task_id.as_deref().is_some_and(|ltid| {
                let st = self.read_state();
                st.tasks.get(ltid).is_some_and(|snap| {
                    !snap.archived
                        && snap.stage != Some(TaskStage::Closed)
                        && !Self::is_shared_main_session_task(snap)
                        && snap.status.is_live()
                })
            });
            if has_live_linked_task {
                continue;
            }

            let holder = {
                let raw = tkt.assignee_agent_key.trim();
                if !raw.is_empty() && self.is_registered_agent(raw) {
                    raw.to_string()
                } else {
                    let target_explicit =
                        ha_types::default_explicit_agent_for_project(&tkt.project_id);
                    if self.is_registered_agent(&target_explicit) {
                        target_explicit
                    } else {
                        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                    }
                }
            };

            let ref_ts_str = if !tkt.updated_at.trim().is_empty() {
                tkt.updated_at.as_str()
            } else {
                tkt.created_at.as_str()
            };
            let age_secs = chrono::DateTime::parse_from_rfc3339(ref_ts_str)
                .map(|dt| (now_utc - dt.with_timezone(&chrono::Utc)).num_seconds())
                .unwrap_or(HOLDER_WATCHDOG_GRACE_SECS);

            let effective_wake_holder =
                if ConsoleAgentRole::from_agent_key(&holder) == ConsoleAgentRole::Implicit {
                    if !tkt.project_id.is_empty() && !ha_types::is_global_project(&tkt.project_id) {
                        ha_types::agent_key_for_project(&tkt.project_id, ConsoleAgentRole::Explicit)
                    } else {
                        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                    }
                } else {
                    holder.clone()
                };

            let (holder_is_busy, holder_is_paused, provider_err_hit, wake_marker_raw, err_reported) =
            {
                let st = self.read_state();
                let busy_in_pool = st.active.iter().chain(st.queue.iter()).any(|tid| {
                    st.tasks.get(tid).is_some_and(|t| {
                        t.agent_key.as_deref() == Some(holder.as_str())
                            || t.current_owner.as_deref() == Some(holder.as_str())
                            || t.agent_key.as_deref() == Some(effective_wake_holder.as_str())
                            || t.current_owner.as_deref() == Some(effective_wake_holder.as_str())
                    })
                });
                let main_waiting_approval = st.tasks.values().any(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && t.agent_key.as_deref() == Some(effective_wake_holder.as_str())
                        && Self::is_shared_main_session_task(t)
                        && matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked)
                });
                let busy = busy_in_pool || main_waiting_approval;
                let paused = startup_gate_paused
                    || st.inference_pause.paused_agents.contains_key(&holder)
                    || st
                        .inference_pause
                        .paused_projects
                        .contains_key(&tkt.project_id)
                    || st
                        .inference_pause
                        .paused_projects
                        .contains_key(ha_types::canonical_project_id(&tkt.project_id));

                let failed_task_err = st
                    .tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && ha_operators::status_projection_op::classify_task_status(t.status)
                                .is_provider_error_candidate
                            && (t.ticket_id.as_deref() == Some(tkt.ticket_id.as_str())
                                || (t.agent_key.as_deref() == Some(holder.as_str())
                                    && t.updated_at >= tkt.created_at))
                    })
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .and_then(|t| {
                        let err = t.error.as_ref()?;
                        if is_provider_error(&err.code, &err.message) {
                            Some(ProviderErrHit {
                                task_id: t.task_id.clone(),
                                code: err.code.clone(),
                                message: err.message.clone(),
                                provider_id: t
                                    .provider_id
                                    .clone()
                                    .or_else(|| default_provider_id.clone())
                                    .unwrap_or_else(|| "default".into()),
                                model: t.model_override.clone().unwrap_or_default(),
                            })
                        } else {
                            None
                        }
                    });
                let provider_err = failed_task_err.or_else(|| {
                    let pid = default_provider_id.as_deref()?;
                    if Self::is_provider_circuit_open_in_state(&st, pid) {
                        Some(ProviderErrHit {
                            task_id: tkt
                                .linked_task_id
                                .clone()
                                .unwrap_or_else(|| tkt.ticket_id.clone()),
                            code: "provider.circuit_open".into(),
                            message: format!(
                                "持票 Agent `{holder}` 对应默认 Provider `{pid}` 熔断打开，工单 `{}` 无法推进",
                                tkt.ticket_id
                            ),
                            provider_id: pid.to_string(),
                            model: String::new(),
                        })
                    } else {
                        None
                    }
                });
                let wake_key = format!("orphan_ticket:{}", tkt.ticket_id);
                let wake_marker = st.patrol_woken_parents.get(&wake_key).cloned();
                let err_sig = provider_err.as_ref().map(|e| {
                    format!(
                        "orphan_ticket_err:{}:{}:{}",
                        tkt.ticket_id, e.task_id, e.code
                    )
                });
                let reported = err_sig
                    .as_ref()
                    .is_some_and(|sig| st.patrol_woken_parents.contains_key(sig));
                (busy, paused, provider_err, wake_marker, reported)
            };

            let (wake_count, last_wake_ts) =
                parse_holder_wake_marker(wake_marker_raw.as_deref());
            let facts = TicketHolderWatchdogFacts {
                age_secs,
                holder_is_busy,
                holder_is_paused,
                has_provider_error: provider_err_hit.is_some(),
                provider_error_already_reported: err_reported,
                wake_count,
                secs_since_last_wake: last_wake_ts.map(|ts| now_secs.saturating_sub(ts)),
            };

            match evaluate_ticket_holder_watchdog(&facts) {
                Some(TicketHolderWatchdogOp::WakeHolder) => {
                    wake_grouped_by_holder
                        .entry(holder)
                        .or_insert_with(|| (tkt.project_id.clone(), Vec::new()))
                        .1
                        .push((tkt, wake_count));
                }
                Some(TicketHolderWatchdogOp::ReportProviderErrorToCeo) => {
                    let hit = provider_err_hit.expect("guaranteed by FSM facts");
                    let err_sig = format!(
                        "orphan_ticket_err:{}:{}:{}",
                        tkt.ticket_id, hit.task_id, hit.code
                    );
                    self.write_state()
                        .patrol_woken_parents
                        .insert(err_sig, "reported".into());
                    report_provider_hits.push((tkt, holder, hit));
                }
                Some(TicketHolderWatchdogOp::ReportUnknownState) => {
                    anomaly_ids.push(format!("unknown_watchdog_state:{}", tkt.ticket_id));
                }
                None => {}
            }
        }

        let mut enqueued_holder_wake = false;
        for (holder, (proj_id, tkts)) in wake_grouped_by_holder {
            let list_block = tkts
                .iter()
                .map(|(t, _)| {
                    format!(
                        "- {} [{:?}]：{}（指派：{}）",
                        t.ticket_id, t.status, t.title, t.assignee_agent_key
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let recovery_directive = format!(
                "[持票未转交自动唤醒 · 共 {} 单]\n你名下以下未结案工单当前无存活执行任务且无 Provider 异常：\n{}\n\n请立即处理避免静默卡滞：\n1. 仍需推进的工单请立即派发/转交执行（项目内用 task.create 派给隐式 Agent，跨项目用 ticket.create 转交目标显式 Agent）；\n2. 已完成、重复或过时的工单请调用 ticket.resolve / ticket.reject 正式结案。",
                tkts.len(),
                list_block
            );
            let inbox_target =
                if ConsoleAgentRole::from_agent_key(&holder) == ConsoleAgentRole::Implicit {
                    if !proj_id.is_empty() && !ha_types::is_global_project(&proj_id) {
                        ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit)
                    } else {
                        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                    }
                } else {
                    holder.clone()
                };
            let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                target_agent_key: inbox_target,
                project_id: Some(proj_id.clone()),
                category: ha_types::InboxCategory::Watchdog,
                priority: ha_types::InboxPriority::P1,
                title: format!("持票未转交自动唤醒（{} 单）", tkts.len()),
                summary: recovery_directive.clone(),
                source: "framework-monitor".into(),
                dedupe_key: Some(format!("orphan_tickets:{holder}")),
                ref_task_id: None,
                ref_ticket_id: tkts.first().map(|(t, _)| t.ticket_id.clone()),
            });
            if self.wake_idle_ticket_holder(
                &holder,
                Some(&proj_id),
                "ticket_holder_watchdog",
                &recovery_directive,
            ) {
                enqueued_holder_wake = true;
                let mut st = self.write_state();
                for (t, prev_count) in tkts {
                    let wake_key = format!("orphan_ticket:{}", t.ticket_id);
                    st.patrol_woken_parents.insert(
                        wake_key,
                        format_holder_wake_marker(prev_count.saturating_add(1), now_secs),
                    );
                    woken_orphan_tickets.push(t.ticket_id);
                }
            }
        }
        if enqueued_holder_wake {
            self.drain_queue();
        }

        for (tkt, holder, hit) in report_provider_hits {
            self.report_provider_error_to_active_ceo(crate::cluster::ProviderErrorReport {
                source_node_id: self.local_node_id(),
                task_id: hit.task_id,
                task_title: format!("持票阻塞 [{}] {}", tkt.ticket_id, tkt.title),
                project_id: Some(tkt.project_id.clone()),
                agent_key: holder,
                provider_id: hit.provider_id,
                model: hit.model,
                code: hit.code,
                message: hit.message,
                tried_providers: Vec::new(),
                ticket_id: Some(tkt.ticket_id.clone()),
                error_sample_path: None,
            });
            reported_provider_error_tickets.push(tkt.ticket_id);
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
}
