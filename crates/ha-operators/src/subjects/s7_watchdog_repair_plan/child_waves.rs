// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

pub(crate) fn build_effective_tasks<'a>(
    raw_tasks: &'a HashMap<String, TaskSnapshot>,
    planned_closed: &HashMap<String, TaskStatus>,
    scratch: &'a mut Option<HashMap<String, TaskSnapshot>>,
) -> &'a HashMap<String, TaskSnapshot> {
    let cloned = logic::not(planned_closed.is_empty()).then(|| {
        let mut cloned = raw_tasks.clone();
        for (tid, st_out) in planned_closed {
            let Some(entry) = cloned.get_mut(tid) else {
                continue;
            };
            entry.status = *st_out;
            entry.stage = Some(TaskStage::Closed);
        }
        cloned
    });
    *scratch = cloned;
    scratch.as_ref().unwrap_or(raw_tasks)
}

/// Step 2 (`s7_watchdog_anomaly_repair_plan`): folds Phase 2 (`CHILD_WAVE_SETTLEMENT_TABLE`)
/// including DAG sibling automatic-successor consumption and continuation cards.
pub(crate) fn fold_settled_child_wave_plans(
    ctx: &WatchdogRepairContext<'_>,
    stage1: WatchdogStage1Port,
) -> Result<WatchdogStage2Port, String> {
    let mut body = *stage1.0;
    let mut scratch = None;
    let tasks = build_effective_tasks(ctx.tasks, &body.planned_closed_outcomes, &mut scratch);
    let queue_set: HashSet<&str> = ctx
        .queue
        .iter()
        .map(String::as_str)
        .filter(|id| !body.planned_closed_outcomes.contains_key(*id))
        .collect();
    let now_utc = Utc
        .timestamp_opt(body.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);

    let pruned_set: HashSet<&str> = body
        .prune_orphan_child_ids
        .iter()
        .map(String::as_str)
        .collect();
    let mut by_parent: HashMap<&str, Vec<TaskSnapshot>> = HashMap::new();
    for t in tasks.values() {
        let eligible = logic::and(
            logic::not(t.archived),
            logic::not(pruned_set.contains(t.task_id.as_str())),
        );
        let Some(pid) = eligible.then(|| t.parent_task_id.as_deref()).flatten() else {
            continue;
        };
        by_parent.entry(pid).or_default().push(t.clone());
    }

    for (pid, mut kids) in by_parent {
        let Some(parent) = tasks.get(pid) else {
            continue;
        };
        let parent_eligible =
            is_parent_eligible_for_child_wave_wakeup(parent.archived, parent.stage, parent.status);
        let all_children_settled = !kids.is_empty()
            && kids
                .iter()
                .all(|k| is_child_status_settled_for_wave(k.status));
        let newest_child_ts = kids
            .iter()
            .map(|k| k.updated_at.as_str())
            .max()
            .unwrap_or("");
        let now_ms = now_utc.timestamp_millis().max(0) as u64;
        let freshness_window_ms =
            ((ANOMALY_WAVE_FRESHNESS_SECS.max(0) as u64) + 1).saturating_mul(1000);
        let within_freshness_window = DateTime::parse_from_rfc3339(newest_child_ts)
            .map(|parsed_ts| {
                let anchor_ms = parsed_ts.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                !eval_shared_time_window(now_ms, anchor_ms, freshness_window_ms).expired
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
        let child_consumed_by_automatic_successor = |k: &TaskSnapshot| {
            let bucket =
                TaskOutcomeStatusBucket::classify(k.status, k.stage == Some(TaskStage::Closed));
            let has_automatic_successor = bucket == TaskOutcomeStatusBucket::SucceededOrClosed
                && kids.iter().any(|candidate| {
                    !candidate.archived
                        && candidate.task_id != k.task_id
                        && candidate.depends_on.iter().any(|dep| dep == &k.task_id)
                        && dependency_edge_readiness(
                            k,
                            candidate
                                .dependency_requirements
                                .get(&k.task_id)
                                .copied()
                                .unwrap_or_default(),
                        ) == DependencyReadiness::Satisfied
                });
            evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
                is_user_facing_role: false,
                is_delegated_child: true,
                is_background_internal: false,
                status_bucket: bucket,
                requires_manager_acceptance: k.requires_manager_acceptance,
                is_reviewer: k.subagent_role == Some(SubagentRole::Reviewer),
                has_automatic_successor,
            }) == TaskOutcomeNotifyAction::None
        };
        let leaf_kids: Vec<&TaskSnapshot> = kids
            .iter()
            .filter(|k| !child_consumed_by_automatic_successor(k))
            .collect();
        let all_deliveries_already_consumed =
            !leaf_kids.is_empty() && leaf_kids.iter().all(|k| child_delivery_consumed(k));
        let prev_tokens: HashSet<&str> = ctx
            .patrol_woken_parents
            .get(pid)
            .map(|s| s.split('|').collect())
            .unwrap_or_default();
        let delta_kids: Vec<TaskSnapshot> = kids
            .iter()
            .filter(|k| {
                let token = format!("{}:{:?}:{}", k.task_id, k.status, k.owner_epoch);
                evaluate_child_wave_continuation_item(ChildWaveContinuationItemFacts {
                    is_zero_turn_dead: k.turn_count == 0
                        && shared_task_lifecycle_flags(k.status).is_failed_or_cancelled,
                    already_reported_in_prev_wave: prev_tokens.contains(token.as_str()),
                    delivery_consumed_by_parent: child_delivery_consumed(k),
                }) == ChildWaveContinuationItemAction::Include
            })
            .cloned()
            .collect();

        let parent_in_active =
            ctx.active.contains(pid) && !body.planned_closed_outcomes.contains_key(pid);
        let action = evaluate_child_wave_settlement(ChildWaveSettlementFacts {
            parent_eligible,
            all_children_settled,
            within_freshness_window,
            has_newly_settled_children: !delta_kids.is_empty(),
            wave_already_woken: ctx.patrol_woken_parents.get(pid).map(String::as_str)
                == Some(sig.as_str())
                || all_deliveries_already_consumed,
            parent_in_active,
            parent_in_queue: queue_set.contains(pid),
        });

        let Some(()) = cmp::ne(action, ChildWaveSettlementAction::Skip).then_some(()) else {
            continue;
        };
        let Some(()) = cmp::ne(
            action,
            ChildWaveSettlementAction::ScheduleActivePendingRequeue,
        )
        .then_some(()) else {
            let (_, _, continuation_directive) =
                format_child_wave_continuation_directive(parent, &delta_kids);
            let event_id = format!("child-wave:{pid}:{sig}");
            body.active_requeue_waves.push(ActiveRequeueWavePlan {
                parent_task_id: pid.to_string(),
                signature: sig,
                event_id,
                continuation_directive,
            });
            continue;
        };
        {
            let (ok_cnt, fail_cnt, continuation_directive) =
                format_child_wave_continuation_directive(parent, &delta_kids);
            let target_agent = parent
                .current_owner
                .clone()
                .or_else(|| parent.agent_key.clone())
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
            let human_items: Vec<Value> = delta_kids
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
                        let status_str = classify_task_status(k.status).child_wave_outcome_str;
                        json!({
                            "taskId": k.task_id,
                            "title": k.title,
                            "status": status_str,
                            "summary": sum,
                            "agentKey": k.current_owner.as_deref().or(k.agent_key.as_deref()).unwrap_or(""),
                        })
                    })
                    .collect();
            let card_status = mux::mux2(fail_cnt > 0, "failed", "succeeded");
            let human_summary = delta_kids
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
                .join("\n");
            let source_agent = delta_kids
                .first()
                .and_then(|k| k.current_owner.as_deref().or(k.agent_key.as_deref()))
                .unwrap_or("implicit");
            let event_card = json!({
                "kind": "subtask_receipt",
                "status": card_status,
                "sourceAgent": source_agent,
                "taskId": parent.task_id,
                "taskTitle": parent.title,
                "projectId": parent.project_id,
                "projectDone": false,
                "succeededCount": ok_cnt,
                "failedCount": fail_cnt,
                "items": human_items,
                "summary": human_summary,
            });
            let progress_note = format!(
                "已回收 {}/{} 个新结束子任务回执，正在唤醒继续推进",
                ok_cnt,
                delta_kids.len()
            );
            body.full_parent_wave_wakes.push(FullParentWaveWakePlan {
                parent_task_id: parent.task_id.clone(),
                parent_project_id: parent.project_id.clone(),
                signature: sig,
                target_agent,
                child_count: delta_kids.len(),
                succeeded_count: ok_cnt,
                failed_count: fail_cnt,
                continuation_directive,
                progress_note,
                event_card,
                human_summary,
            });
        }
    }

    Ok(WatchdogStage2Port(Box::new(body)))
}
