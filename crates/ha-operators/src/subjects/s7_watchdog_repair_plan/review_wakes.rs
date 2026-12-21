// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

/// Step 3 (`s7_watchdog_anomaly_repair_plan`): folds Phase 3 (`REVIEW_WAKEUP_CANDIDATE_TABLE`
/// + `REVIEW_WAKEUP_ROUTING_TABLE`) over post-Stage-1 tasks.
pub(crate) fn fold_ready_for_review_wake_plans(
    ctx: &WatchdogRepairContext<'_>,
    stage2: WatchdogStage2Port,
) -> Result<WatchdogStage3Port, String> {
    let mut body = *stage2.0;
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

    'tasks: for t in tasks.values() {
        let Some(()) = logic::not(pruned_set.contains(t.task_id.as_str())).then_some(()) else {
            continue;
        };
        let parent_cannot_wake = t
            .parent_task_id
            .as_deref()
            .and_then(|pid| tasks.get(pid))
            .map(|p| {
                logic::or3(
                    p.archived,
                    cmp::eq(p.stage, Some(TaskStage::Closed)),
                    classify_task_status(p.status).is_parent_terminal_for_review,
                )
            })
            .unwrap_or(true);
        let raw_owner = t.current_owner.as_deref().unwrap_or("");
        let owner_is_user_facing = ha_types::is_user_facing_agent_key(raw_owner);
        let fallback_target = (ctx.resolve_fallback_explicit_hub)(t);
        let prospective_target_owner =
            mux::mux2(owner_is_user_facing, raw_owner, fallback_target.as_str());
        let delivery_already_consumed_by_closed_owner = t
            .checkpoint
            .as_ref()
            .map(|c| c.checkpoint_id.as_str())
            .is_some_and(|ckpt_id| {
                tasks.values().any(|owner_task| {
                    !owner_task.archived
                        && owner_task.stage == Some(TaskStage::Closed)
                        && owner_task.agent_key.as_deref() == Some(prospective_target_owner)
                        && owner_task
                            .consumed_delivery_ids
                            .iter()
                            .any(|cid| cid == ckpt_id)
                })
            });
        let eligible_orphan_review_status = !t.archived
            && t.stage != Some(TaskStage::Closed)
            && classify_task_status(t.status).is_orphan_review_candidate;
        let has_live_children = tasks.values().any(|child| {
            !child.archived
                && child.stage != Some(TaskStage::Closed)
                && !child.status.is_terminal()
                && child.parent_task_id.as_deref() == Some(t.task_id.as_str())
        });
        let in_active_or_queue = (ctx.active.contains(&t.task_id)
            && !body.planned_closed_outcomes.contains_key(&t.task_id))
            || queue_set.contains(t.task_id.as_str());
        let now_ms = now_utc.timestamp_millis().max(0) as u64;
        let freshness_window_ms =
            ((ANOMALY_WAVE_FRESHNESS_SECS.max(0) as u64) + 1).saturating_mul(1000);
        let within_freshness_window = DateTime::parse_from_rfc3339(&t.updated_at)
            .map(|parsed_ts| {
                let anchor_ms = parsed_ts.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                !eval_shared_time_window(now_ms, anchor_ms, freshness_window_ms).expired
            })
            .unwrap_or(true);
        let sig = format!("review:{}:{}", t.task_id, t.owner_epoch);
        let target_owner_is_busy = ctx
            .active
            .iter()
            .map(String::as_str)
            .chain(queue_set.iter().copied())
            .any(|id| {
                tasks.get(id).is_some_and(|live| {
                    effective_execution_holder(live) == prospective_target_owner
                })
            });
        let ckpt_id = t.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str());
        let wake_prefix = format!("review:{}:{}:", t.task_id, t.owner_epoch);
        let review_ts = DateTime::parse_from_rfc3339(&t.updated_at)
            .map(|dt| dt.with_timezone(&Utc))
            .ok();
        let target_owner_waits_for_human = tasks.values().any(|live| {
            let is_target_actor = logic::or(
                cmp::eq(live.agent_key.as_deref(), Some(prospective_target_owner)),
                cmp::eq(
                    live.current_owner.as_deref(),
                    Some(prospective_target_owner),
                ),
            );
            let human_pending = logic::and(
                task_waits_for_approval(live),
                live.pending_approval
                    .as_ref()
                    .is_some_and(|p| p.requires_human),
            );
            let eligible = logic::and4(
                logic::not(live.archived),
                cmp::ne(live.stage, Some(TaskStage::Closed)),
                is_target_actor,
                human_pending,
            );
            let Some(()) = eligible.then_some(()) else {
                return false;
            };
            let approval_created_at = live
                .pending_approval
                .as_ref()
                .map(|p| p.created_at.as_str())
                .unwrap_or(live.updated_at.as_str());
            let approval_ts = DateTime::parse_from_rfc3339(approval_created_at)
                .map(|dt| dt.with_timezone(&Utc))
                .ok();
            let consumed_review_delivery = live
                .consumed_delivery_ids
                .iter()
                .any(|cid| ckpt_id.is_some_and(|id| cid == id) || cid.starts_with(&wake_prefix));
            let human_wait_created_at_or_after_review = consumed_review_delivery
                || 'ts: {
                    let Some(a) = approval_ts else {
                        break 'ts approval_created_at >= t.updated_at.as_str();
                    };
                    let Some(r) = review_ts else {
                        break 'ts approval_created_at >= t.updated_at.as_str();
                    };
                    break 'ts a >= r;
                };
            let is_same_task_or_lineage = live.task_id == t.task_id
                || ha_types::task_has_ancestor(tasks, t, &live.task_id, 16);
            let is_same_ticket = t
                .ticket_id
                .as_deref()
                .is_some_and(|tk| !tk.is_empty() && live.ticket_id.as_deref() == Some(tk));
            let is_owner_shared_main_session = live.parent_task_id.is_none()
                && live.subagent_role.is_none()
                && live.agent_key.as_deref() == Some(prospective_target_owner);
            crate::fsm::evaluate_review_owner_human_wait_scope(
                crate::fsm::ReviewOwnerHumanWaitScopeFacts {
                    is_same_task_or_lineage,
                    is_same_ticket,
                    is_owner_shared_main_session,
                    human_wait_created_at_or_after_review,
                },
            ) == crate::fsm::ReviewOwnerHumanWaitRelation::BlocksReviewWakeup
        });
        let target_owner_is_ceo = prospective_target_owner == DEFAULT_CEO_AGENT_KEY;
        let (attempt_count, last_ts) =
            parse_review_wakeup_marker(ctx.patrol_woken_parents.get(&sig).map(String::as_str));
        let cooldown_elapsed = attempt_count == 0
            || eval_shared_time_window(
                (body.now_epoch_secs.max(0) as u64).saturating_mul(1000),
                (last_ts.max(0) as u64).saturating_mul(1000),
                (REVIEW_WAKEUP_RETRY_COOLDOWN_SECS.max(0) as u64).saturating_mul(1000),
            )
            .expired;
        let retry_action = evaluate_review_wakeup_retry_policy(ReviewWakeupRetryFacts {
            target_owner_is_busy,
            target_owner_waits_for_human,
            target_owner_is_ceo,
            attempt_count,
            cooldown_elapsed,
        });
        let action = evaluate_review_wakeup_candidate(ReviewWakeupCandidateFacts {
            eligible_orphan_review_status,
            parent_cannot_wake,
            in_active_or_queue,
            has_live_children,
            owner_is_user_facing,
            is_top_level_empty_owner: t.parent_task_id.is_none() && raw_owner.is_empty(),
            within_freshness_window,
            retry_action,
        });
        let last_summary = t
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .unwrap_or("子执行已交回结果");
        let consumed_context_note = mux::mux2(
            delivery_already_consumed_by_closed_owner,
            "\n注：检测到原负责人的已关闭任务曾消费该检查点，但未正式结算本子任务，请立即核查并收口。",
            "",
        );
        let (is_orphan_fallback, is_ceo_escalation) = 'action: {
            let ReviewWakeupCandidateAction::Skip = action else {
                let ReviewWakeupCandidateAction::ConvergeFailed = action else {
                    let ReviewWakeupCandidateAction::HandoffAndWakeFallbackExplicitHub = action
                    else {
                        let ReviewWakeupCandidateAction::EscalateToCeo = action else {
                            break 'action (false, false);
                        };
                        break 'action (false, true);
                    };
                    break 'action (true, false);
                };
                let notify_owner = mux::mux2_owned(
                    !prospective_target_owner.is_empty(),
                    prospective_target_owner.to_string(),
                    DEFAULT_CEO_AGENT_KEY.to_string(),
                );
                let reason_text = mux::mux2(
                    !within_freshness_window,
                    "超过 24 小时未验收收口",
                    "多次唤醒验收方仍未收口",
                );
                let summary = format!("待验收超时自动失败收口（{reason_text}；未自动标为成功）");
                let raw_owner_note = mux::mux2_owned(
                    raw_owner.is_empty(),
                    String::new(),
                    format!("\n原责任方：{raw_owner}"),
                );
                let notice = format!(
                    "[待验收超时 · 自动失败收口]\n任务「{}」（{}）在待验收状态{}，框架已显式收敛为 failed（rejected），未伪造审批或成功结案。{}{}\n最新交回摘要：{}",
                    t.title,
                    t.task_id,
                    reason_text,
                    raw_owner_note,
                    consumed_context_note,
                    last_summary
                );
                let delivery_event_id = format!("{sig}:timeout");
                body.planned_closed_outcomes
                    .insert(t.task_id.clone(), TaskStatus::Failed);
                body.ready_for_review_timeouts
                    .push(ReadyForReviewTimeoutPlan {
                        task_id: t.task_id.clone(),
                        project_id: t.project_id.clone(),
                        title: t.title.clone(),
                        turn_count: t.turn_count,
                        signature: sig,
                        raw_owner: raw_owner.to_string(),
                        notify_owner,
                        owner_epoch: t.owner_epoch,
                        summary,
                        notice,
                        delivery_event_id,
                    });
                continue 'tasks;
            };
            continue 'tasks;
        };
        let target_owner = mux::mux2_owned(
            is_ceo_escalation,
            DEFAULT_CEO_AGENT_KEY.to_string(),
            mux::mux2_owned(is_orphan_fallback, fallback_target, raw_owner.to_string()),
        );
        let review_directive = mux::mux2_owned(
            is_ceo_escalation,
            format!(
                "[待验收升级 CEO · 逾期未收口]\n任务「{}」（{}）的原责任方（{}）经 {} 次唤醒仍未结算，框架已升级至 {} 裁决收口（未变更 ownerEpoch）。{}\n最新交回摘要：{}\n\n请立即处理：\n1. 核查交付证据后调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 或 outcome=\"failed\" 正式关闭；\n2. 若需继续返工，重新派发执行任务；\n3. 若确需人类决策，调用 ask.user(question=\"...\", options=[...])。",
                t.title,
                t.task_id,
                raw_owner,
                attempt_count,
                target_owner,
                consumed_context_note,
                last_summary,
                t.task_id
            ),
            mux::mux2_owned(
                is_orphan_fallback,
                format!(
                    "[孤儿任务兜底 · 回流显式 Agent]\n子任务「{}」（{}）的父任务已关闭或不存在，原接收方（{}）未承接，框架已自动兜底回流给你（{}）。{}\n最新交回摘要：{}\n\n请立即核查并处理：\n1. 若该孤儿任务仍有未完成工作，请立即重新派发给本项目隐式 Agent（ticket.create / task.create）继续执行；\n2. 若目标已全部达成或已作废，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若确实需要用户拍板，调用 ask.user(question=\"...\", options=[...])。",
                    t.title, t.task_id, raw_owner, target_owner, consumed_context_note, last_summary, t.task_id
                ),
                format!(
                    "[待验收回执 · 自动唤醒发起人汇报与收口]\n任务「{}」（{}）执行已完成并将责任交回给你（{}），当前处于待验收状态。{}\n最新交回摘要：{}\n\n请立即完成收口：\n1. 向用户清晰汇报已完成的结果、关键产物与状态变化；\n2. 若目标已完全达成且无需用户额外确认，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若需要用户验收、确认或选择下一步，必须调用 ask.user(question=\"...\", options=[\"确认验收并关闭\", \"需要补充修改\", ...]) 向用户呈现清晰可点击的选项，严禁静默停在待验收状态。",
                    t.title, t.task_id, target_owner, consumed_context_note, last_summary, t.task_id
                ),
            ),
        );
        let runtime_holder = effective_execution_holder(t);
        let route_action = mux::mux2(
            is_ceo_escalation,
            ReviewWakeupRouteAction::WakeTargetOwnerRuntime,
            evaluate_review_wakeup_route(runtime_holder, &target_owner),
        );
        let next_attempt = attempt_count.saturating_add(1);
        let delivery_event_id = format!("{sig}:{next_attempt}");

        body.ready_for_review_wakes.push(ReadyForReviewWakePlan {
            task_id: t.task_id.clone(),
            project_id: t.project_id.clone(),
            signature: sig,
            raw_owner: raw_owner.to_string(),
            target_owner,
            owner_epoch: t.owner_epoch,
            is_orphan_fallback,
            is_ceo_escalation,
            next_attempt,
            delivery_event_id,
            recorded_at_epoch_secs: body.now_epoch_secs,
            review_directive,
            route_action,
        });
    }

    Ok(WatchdogStage3Port(Box::new(body)))
}
