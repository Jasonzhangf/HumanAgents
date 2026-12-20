use super::*;

/// Step 1 (`s7_watchdog_anomaly_repair_plan`): folds Phase 1 (`ORPHAN_LIVE_POOL_ANOMALY_TABLE`),
/// Phase 1.5 (`ABNORMAL_CHILD_ALERT_TABLE`), tiered dead-node disposition (`DEAD_NODE_DISPOSITION_TABLE`),
/// and orphan terminal cleanup (`ORPHAN_TERMINAL_CLEANUP_TABLE`) with causal simulated closure map.
pub(crate) fn fold_orphan_and_abnormal_child_alerts(
    ctx: &WatchdogRepairContext<'_>,
    req: WatchdogRepairPlanRequest,
) -> Result<WatchdogStage1Port, String> {
    let queue_set: HashSet<&str> = ctx.queue.iter().map(String::as_str).collect();
    let now_utc = Utc
        .timestamp_opt(req.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let now_ms = now_utc.timestamp_millis().max(0) as u64;
    let orphan_grace_ms = (ORPHAN_ROOT_TERMINAL_GRACE_SECS.max(0) as u64).saturating_mul(1000);
    let is_past_grace = |ts_str: &str| {
        DateTime::parse_from_rfc3339(ts_str)
            .ok()
            .is_some_and(|ts| {
                let anchor_ms = ts.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                eval_shared_time_window(now_ms, anchor_ms, orphan_grace_ms).expired
            })
    };

    let mut orphan_anomalies = Vec::new();
    let mut abnormal_child_alerts = Vec::new();
    let mut dead_node_rebuild_alerts = Vec::new();
    let mut prune_orphan_child_ids = Vec::new();
    let mut pruned_set: HashSet<String> = HashSet::new();
    let mut auto_close_tasks = Vec::new();
    let mut planned_closed_outcomes: HashMap<String, TaskStatus> = HashMap::new();

    let non_archived_ids: HashSet<&str> = ctx
        .tasks
        .values()
        .filter(|t| !t.archived)
        .map(|t| t.task_id.as_str())
        .collect();

    for t in ctx.tasks.values() {
        if t.archived {
            continue;
        }
        let parent_id = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let parent_opt = parent_id.and_then(|pid| ctx.tasks.get(pid));
        let parent_missing_or_archived = parent_id.is_some_and(|pid| !non_archived_ids.contains(pid));
        let parent_is_terminal_or_closed = parent_opt.is_some_and(|p| {
            p.archived
                || p.stage == Some(TaskStage::Closed)
                || shared_task_lifecycle_flags(p.status).is_failed_or_cancelled
                || has_terminated_ancestor(p, ctx.tasks)
        });
        let child_is_unsettled_execution = t.stage != Some(TaskStage::Closed)
            && matches!(
                t.status,
                TaskStatus::Created
                    | TaskStatus::Queued
                    | TaskStatus::Running
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            );
        let child_is_zero_turn_prespawned_dead = t.turn_count == 0
            && !t.depends_on.is_empty()
            && shared_task_lifecycle_flags(t.status).is_failed_or_cancelled;
        match evaluate_watchdog_orphan_child_prune(WatchdogOrphanChildPruneFacts {
            is_child_task: parent_id.is_some(),
            parent_missing_or_archived,
            parent_is_terminal_or_closed,
            child_is_unsettled_execution,
            child_is_zero_turn_prespawned_dead,
            is_stale_past_grace: is_past_grace(&t.updated_at),
        }) {
            WatchdogOrphanChildPruneAction::PruneOrphanChild => {
                pruned_set.insert(t.task_id.clone());
                prune_orphan_child_ids.push(t.task_id.clone());
                continue;
            }
            WatchdogOrphanChildPruneAction::SuppressOrphanAlerts => {
                continue;
            }
            WatchdogOrphanChildPruneAction::Keep => {}
        }

        let in_active_or_queue =
            ctx.active.contains(&t.task_id) || queue_set.contains(t.task_id.as_str());
        let holder = t
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| t.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
        let orphan_sig = format!("anomaly:{}", t.task_id);
        let orphan_action = evaluate_orphan_live_pool_anomaly(OrphanLivePoolFacts {
            archived: t.archived,
            is_stage_closed: t.stage == Some(TaskStage::Closed),
            is_orphan_live_candidate: classify_task_status(t.status).is_orphan_live_candidate,
            in_active_or_queue,
            already_notified: ctx.patrol_woken_parents.contains_key(&orphan_sig),
            has_distinct_creator: t.creator_id.as_deref().is_some_and(|c| c != holder),
        });
        if matches!(
            orphan_action,
            OrphanLivePoolAction::NotifyHolderOnly | OrphanLivePoolAction::NotifyHolderAndCreator
        ) {
            let notice = format!(
                "[任务状态异常通知] 任务「{}」（{}）持久化状态为运行/排队中，但当前不在活跃执行池。请由派发者检查后决定调用 task.resume 恢复或重新派发。",
                t.title, t.task_id
            );
            let creator_to_notify = if orphan_action == OrphanLivePoolAction::NotifyHolderAndCreator
            {
                t.creator_id.clone()
            } else {
                None
            };
            orphan_anomalies.push(OrphanLivePoolPlan {
                task_id: t.task_id.clone(),
                signature: orphan_sig,
                holder,
                creator_to_notify,
                notice,
            });
        }

        let parent_pair = t
            .parent_task_id
            .as_ref()
            .and_then(|pid| ctx.tasks.get(pid).map(|p| (pid, p)));
        let has_open_parent =
            parent_pair.is_some_and(|(_, p)| !p.archived && p.stage != Some(TaskStage::Closed));
        let child_sig = format!("child-abnormal:{}:{:?}", t.task_id, t.status);
        let child_action = evaluate_abnormal_child_alert(AbnormalChildAlertFacts {
            child_archived: t.archived,
            is_abnormal_child_status: classify_task_status(t.status).is_abnormal_child_alert,
            has_open_parent,
            already_notified: ctx.patrol_woken_parents.contains_key(&child_sig),
        });
        if child_action == AbnormalChildAlertAction::AlertParentImmediate {
            if let Some((pid, parent)) = parent_pair {
                let target_agent = parent
                    .current_owner
                    .clone()
                    .or_else(|| parent.agent_key.clone())
                    .filter(|a| a != "user")
                    .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
                let st_label = classify_task_status(t.status)
                    .abnormal_child_label_zh
                    .unwrap_or("已失败");
                let notice = format!(
                    "[子任务异常通知 · 无需巡航] 子任务「{}」（{}）已变为「{st_label}」。请父任务（{pid}）立即检查并决定调用 task.resume 恢复、重派替代子任务，或将其收口。",
                    t.title, t.task_id
                );
                abnormal_child_alerts.push(AbnormalChildAlertPlan {
                    child_task_id: t.task_id.clone(),
                    parent_task_id: pid.clone(),
                    signature: child_sig,
                    target_agent,
                    status: t.status,
                    notice,
                });
            }
        }
    }

    // 1b. Tiered dead-node management (`DEAD_NODE_DISPOSITION_TABLE`)
    for t in ctx.tasks.values() {
        if t.archived || t.stage == Some(TaskStage::Closed) || pruned_set.contains(&t.task_id) {
            continue;
        }
        let live_parent = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|pid| ctx.tasks.get(pid))
            .filter(|p| {
                !p.archived
                    && p.stage != Some(TaskStage::Closed)
                    && !shared_task_lifecycle_flags(p.status).is_failed_or_cancelled
                    && !has_terminated_ancestor(p, ctx.tasks)
            });
        let has_live_parent = live_parent.is_some();
        let eval = evaluate_task_upstream_deps_shared(t, ctx.tasks, false, false);
        let is_upstream_dep_failure = t.status == TaskStatus::Failed
            && t.error
                .as_ref()
                .is_some_and(|e| is_upstream_dependency_failure_error_code(&e.code));
        let is_dead_node = eval.dead_producer || (!has_live_parent && is_upstream_dep_failure);
        let sig = format!("dead-node-rebuild:{}", t.task_id);
        let dispatcher_already_notified = ctx.patrol_woken_parents.contains_key(&sig);
        let Ok(action) = evaluate_dead_node_disposition(DeadNodeDispositionFacts {
            is_dead_node,
            has_live_parent,
            dispatcher_already_notified,
        }) else {
            continue;
        };
        match action {
            DeadNodeDispositionAction::Ignore => {}
            DeadNodeDispositionAction::NotifyDispatcherForRebuild => {
                if let Some(parent) = live_parent {
                    let target_agent = parent
                        .current_owner
                        .clone()
                        .or_else(|| parent.agent_key.clone())
                        .filter(|a| a != "user")
                        .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
                    let deps_desc = if eval.dead_dep_ids.is_empty() {
                        "前置依赖已失效".to_string()
                    } else {
                        eval.dead_dep_ids.join(", ")
                    };
                    let notice = format!(
                        "[死节点重建通知] 框架侦测到死节点「{}」（{}），失效前置依赖：[{deps_desc}]。请派发者任务（{}）立即检查并按当前最新事实实时重建（rebuild）替代任务。",
                        t.title, t.task_id, parent.task_id
                    );
                    dead_node_rebuild_alerts.push(DeadNodeRebuildNotifyPlan {
                        child_task_id: t.task_id.clone(),
                        parent_task_id: parent.task_id.clone(),
                        target_agent,
                        status: t.status,
                        dead_dep_ids: eval.dead_dep_ids,
                        signature: sig,
                        notice,
                    });
                }
            }
            DeadNodeDispositionAction::ForceKillOrphanDeadNode => {
                let (close_outcome, closed_status) = match t.status {
                    TaskStatus::Failed => ("failed", TaskStatus::Failed),
                    TaskStatus::Succeeded => ("succeeded", TaskStatus::Succeeded),
                    _ => ("stopped", TaskStatus::Stopped),
                };
                planned_closed_outcomes.insert(t.task_id.clone(), closed_status);
                auto_close_tasks.push(WatchdogForceCloseTaskPlan {
                    task_id: t.task_id.clone(),
                    title: t.title.clone(),
                    turn_count: t.turn_count,
                    needs_stopped_checkpoint: !shared_task_lifecycle_flags(t.status).is_terminal,
                    close_outcome,
                    summary: "死节点父任务不存在或已终结，框架强制终止并收口",
                    process_label: "死节点父任务不存在，强制收口",
                    reason: WatchdogAutoCloseReason::ForcedDeadNodeKill,
                });
            }
        }
    }

    // 1c. Orphan terminal node cleanup (`ORPHAN_TERMINAL_CLEANUP_TABLE`) over post-1b simulated tasks
    let simulated_tasks: Option<HashMap<String, TaskSnapshot>>;
    let effective_tasks: &HashMap<String, TaskSnapshot> = if planned_closed_outcomes.is_empty() {
        ctx.tasks
    } else {
        let mut cloned = ctx.tasks.clone();
        for (tid, st_out) in &planned_closed_outcomes {
            if let Some(entry) = cloned.get_mut(tid) {
                entry.status = *st_out;
                entry.stage = Some(TaskStage::Closed);
            }
        }
        simulated_tasks = Some(cloned);
        simulated_tasks.as_ref().unwrap()
    };

    let mut live_parents_with_live_children: HashSet<String> = HashSet::new();
    let mut live_downstream_targets: HashSet<String> = HashSet::new();
    for t in effective_tasks.values() {
        if t.archived || t.stage == Some(TaskStage::Closed) || pruned_set.contains(&t.task_id) {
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
        if !shared_task_lifecycle_flags(t.status).is_failed_or_cancelled
            && !has_terminated_ancestor(t, effective_tasks)
        {
            for dep_id in &t.depends_on {
                live_downstream_targets.insert(dep_id.clone());
            }
        }
    }

    for t in effective_tasks.values() {
        if t.archived || t.stage == Some(TaskStage::Closed) || pruned_set.contains(&t.task_id) {
            continue;
        }
        let parent_id = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_parent_id = parent_id.is_some();
        let has_live_parent = parent_id
            .and_then(|pid| effective_tasks.get(pid))
            .is_some_and(|p| {
                !p.archived
                    && p.stage != Some(TaskStage::Closed)
                    && !shared_task_lifecycle_flags(p.status).is_failed_or_cancelled
                    && !has_terminated_ancestor(p, effective_tasks)
                    && (p.status != TaskStatus::Succeeded
                        || live_parents_with_live_children.contains(&p.task_id)
                        || !is_past_grace(&p.updated_at))
            });
        let facts = OrphanTerminalCleanupFacts {
            is_unclosed_failed_or_stopped: shared_task_lifecycle_flags(t.status)
                .is_failed_or_cancelled,
            is_unclosed_ready_for_review_child: has_parent_id
                && matches!(t.status, TaskStatus::ReadyForReview | TaskStatus::Succeeded),
            has_parent_id,
            has_live_parent,
            has_live_downstream_dependent: live_downstream_targets.contains(&t.task_id),
            has_live_children: live_parents_with_live_children.contains(&t.task_id),
            is_stale_past_grace: is_past_grace(&t.updated_at),
            has_pending_human_gate: t.pending_ask.is_some()
                || t.pending_approval.as_ref().is_some_and(|ap| ap.requires_human),
            is_shared_main_session: (ctx.is_shared_main_session)(t),
        };
        if evaluate_orphan_terminal_cleanup(facts)
            .is_ok_and(|act| act == OrphanTerminalCleanupAction::AutoCloseOrphan)
        {
            let (close_outcome, closed_status) = match t.status {
                TaskStatus::Failed => ("failed", TaskStatus::Failed),
                _ => ("stopped", TaskStatus::Stopped),
            };
            planned_closed_outcomes.insert(t.task_id.clone(), closed_status);
            auto_close_tasks.push(WatchdogForceCloseTaskPlan {
                task_id: t.task_id.clone(),
                title: t.title.clone(),
                turn_count: t.turn_count,
                needs_stopped_checkpoint: !shared_task_lifecycle_flags(t.status).is_terminal,
                close_outcome,
                summary: "无存活父任务且无下游依赖的孤儿终态任务，看门狗自动收口",
                process_label: "孤儿终态任务自动收口",
                reason: WatchdogAutoCloseReason::OrphanTerminalAutoClose,
            });
        }
    }

    prune_orphan_child_ids.sort();
    Ok(WatchdogStage1Port(Box::new(AdmittedWatchdogRepairBody {
        now_epoch_secs: req.now_epoch_secs,
        include_ticket_holders: req.include_ticket_holders,
        orphan_anomalies,
        abnormal_child_alerts,
        dead_node_rebuild_alerts,
        prune_orphan_child_ids,
        auto_close_tasks,
        planned_closed_outcomes,
        ..Default::default()
    })))
}

