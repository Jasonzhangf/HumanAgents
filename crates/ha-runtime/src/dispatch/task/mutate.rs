use super::{ok_json, BoxToolFuture, KernelToolCtx};
use ha_operators::task_ops::task_handoff_op;
use ha_types::{JournalSink, TaskStage, DEFAULT_CEO_AGENT_KEY};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use ha_operators::dag_sched_op::{evaluate_dependency_wait_edge_in_scope, DependencyReadiness};
use ha_operators::fsm::task_fsm_op::{
    evaluate_manager_handoff_decision, format_manager_handoff_deny_message, ManagerHandoffFacts,
    ManagerHandoffOp, ManagerHandoffVerdict, PriorManagerDecisionState,
};

fn op_task_manager_decision(ctx: &KernelToolCtx<'_>, accept: bool) -> Result<String, String> {
    let op = if accept {
        ManagerHandoffOp::Accept
    } else {
        ManagerHandoffOp::Reject
    };
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let reason_opt = ctx.args.trimmed("reason").filter(|r| !r.is_empty());
    let projected = ctx
        .rt
        .get_task_full(tid)
        .ok_or_else(|| format!("unknown task: {tid}"))?;
    let snap = projected.snapshot;
    let resolved_event_id = ctx
        .args
        .trimmed("deliveryEventId")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| snap.checkpoint.as_ref().map(|c| c.checkpoint_id.clone()))
        .ok_or_else(|| "target task has no submitted delivery checkpoint to accept/reject".to_string())?;
    let event_id = resolved_event_id.as_str();
    let version = ctx
        .args
        .u64("deliveryVersion")
        .unwrap_or(snap.delivery_version);

    let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(tid));
    let matches_tuple = |e: &ha_types::JournalEntry| {
        e.data.get("deliveryEventId").and_then(Value::as_str) == Some(event_id)
            && e.data.get("deliveryVersion").and_then(Value::as_u64) == Some(version)
    };
    let has_opposite_decision = entries
        .iter()
        .any(|e| e.kind == op.opposite_event_kind() && matches_tuple(e));
    let same_decision_entry = entries
        .iter()
        .enumerate()
        .find(|(_, e)| e.kind == op.decision_event_kind() && matches_tuple(e));
    let prior_decision = if has_opposite_decision {
        PriorManagerDecisionState::OppositeDecision
    } else if same_decision_entry.is_some() {
        PriorManagerDecisionState::SameDecision
    } else {
        PriorManagerDecisionState::None
    };

    let fresh_opt = if same_decision_entry.is_some() {
        ctx.rt.store.rebuild_task_snapshot(tid)
    } else {
        None
    };

    let accept_replay_has_unreleased_dependents = match (op, same_decision_entry, fresh_opt.as_ref())
    {
        (ManagerHandoffOp::Accept, Some((_, decision)), Some(fresh))
            if fresh.status == ha_types::TaskStatus::Succeeded
                && fresh.accepted_delivery_event_id.as_deref() == Some(event_id)
                && fresh.accepted_delivery_version == Some(version) =>
        {
            let candidate_dep_ids: Vec<String> = {
                let st = ctx.rt.read_state();
                st.tasks
                    .values()
                    .filter(|dep_task| {
                        dep_task.depends_on.iter().any(|d| d == tid)
                            && dep_task.status == ha_types::TaskStatus::Queued
                            && !st.active.contains(&dep_task.task_id)
                            && !st.queue.iter().any(|q| q == &dep_task.task_id)
                            && evaluate_dependency_wait_edge_in_scope(
                                Some(fresh),
                                dep_task
                                    .dependency_requirements
                                    .get(tid)
                                    .copied()
                                    .unwrap_or_default(),
                                &st.tasks,
                            )
                            .is_ok_and(|plan| plan.readiness == DependencyReadiness::Satisfied)
                    })
                    .map(|dep_task| dep_task.task_id.clone())
                    .collect()
            };
            candidate_dep_ids.iter().any(|dep_tid| {
                let dep_entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(dep_tid));
                !dep_entries
                    .iter()
                    .any(|e| e.kind == "task.started" && e.ts >= decision.ts)
            })
        }
        _ => false,
    };

    let reject_replay_needs_crash_gap_requeue = match (op, same_decision_entry, fresh_opt.as_ref())
    {
        (ManagerHandoffOp::Reject, Some((decision_idx, decision)), Some(fresh)) => {
            let expected_next_version = decision
                .data
                .get("nextDeliveryVersion")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| version.saturating_add(1));
            let no_recovery_attempt_recorded = !entries[decision_idx + 1..]
                .iter()
                .any(|e| matches!(e.kind.as_str(), "task.queued" | "task.started"));
            fresh.status == ha_types::TaskStatus::Queued
                && fresh.delivery_version == expected_next_version
                && fresh
                    .checkpoint
                    .as_ref()
                    .map(|checkpoint| checkpoint.checkpoint_id.as_str())
                    == Some(event_id)
                && fresh.manager_rejection_reason.as_deref()
                    == decision.data.get("reason").and_then(Value::as_str)
                && no_recovery_attempt_recorded
        }
        _ => false,
    };

    let current_delivery_matches = snap.status == ha_types::TaskStatus::ReadyForReview
        && snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()) == Some(event_id)
        && snap.delivery_version == version;

    let verdict = evaluate_manager_handoff_decision(ManagerHandoffFacts {
        op,
        is_persisted_manager: !ctx.holder.is_empty() && snap.manager_id.as_deref() == Some(ctx.holder),
        prior_decision,
        current_delivery_matches,
        has_non_empty_reason: reason_opt.is_some(),
        accept_replay_has_unreleased_dependents,
        reject_replay_needs_crash_gap_requeue,
    })?;

    match verdict {
        ManagerHandoffVerdict::Deny(deny_reason) => {
            Err(format_manager_handoff_deny_message(deny_reason, tid))
        }
        ManagerHandoffVerdict::ReplayIdempotentNoop => {
            if let Some(fresh) = fresh_opt {
                ctx.rt.cache_task_snapshot(tid, fresh);
            }
            ok_json(json!({"taskId": tid, "decision": op.label(), "replayed": true}))
        }
        ManagerHandoffVerdict::ReplayWakeDependents => {
            if let Some(fresh) = fresh_opt {
                ctx.rt.cache_task_snapshot(tid, fresh);
            }
            ctx.rt
                .wake_dependency_dependents(tid)
                .map_err(|e| e.to_string())?;
            ok_json(json!({"taskId": tid, "decision": op.label(), "replayed": true}))
        }
        ManagerHandoffVerdict::ReplayRequeueRejected => {
            if let Some(fresh) = fresh_opt {
                ctx.rt.cache_task_snapshot(tid, fresh);
            }
            ctx.rt.enqueue(tid).map_err(|e| e.to_string())?;
            ok_json(json!({"taskId": tid, "decision": op.label(), "replayed": true}))
        }
        ManagerHandoffVerdict::AcceptAndWakeDependents => {
            let mut data = BTreeMap::new();
            data.insert("managerId".into(), Value::String(ctx.holder.to_string()));
            data.insert(
                "deliveryEventId".into(),
                Value::String(event_id.to_string()),
            );
            data.insert("deliveryVersion".into(), Value::from(version));
            let (_, updated) = ctx
                .rt
                .store
                .cas_task_transition_box(
                    tid,
                    snap.owner_epoch,
                    op.decision_event_kind(),
                    Box::new(move |_, _| data),
                )
                .map_err(|e| e.to_string())?;
            ctx.rt.cache_task_snapshot(tid, updated);
            ctx.rt
                .wake_dependency_dependents(tid)
                .map_err(|e| e.to_string())?;
            ctx.rt.broadcast_update(
                "task.updated",
                json!({"taskId": tid, "managerDecision": op.label()}),
            );
            ok_json(json!({
                "taskId": tid,
                "decision": op.label(),
                "deliveryEventId": event_id,
                "deliveryVersion": version,
                "replayed": false
            }))
        }
        ManagerHandoffVerdict::RejectAndRequeueWithVersionBump => {
            let reason = reason_opt.expect("table verified non-empty reason");
            let next_version = version.saturating_add(1);
            let mut data = BTreeMap::new();
            data.insert("managerId".into(), Value::String(ctx.holder.to_string()));
            data.insert(
                "deliveryEventId".into(),
                Value::String(event_id.to_string()),
            );
            data.insert("deliveryVersion".into(), Value::from(version));
            data.insert("nextDeliveryVersion".into(), Value::from(next_version));
            data.insert("reason".into(), Value::String(reason.to_string()));
            let (_, updated) = ctx
                .rt
                .store
                .cas_task_transition_box(
                    tid,
                    snap.owner_epoch,
                    op.decision_event_kind(),
                    Box::new(move |_, _| data),
                )
                .map_err(|e| e.to_string())?;
            ctx.rt.cache_task_snapshot(tid, updated);
            ctx.rt.enqueue(tid).map_err(|e| e.to_string())?;
            ctx.rt.broadcast_update(
                "task.updated",
                json!({"taskId": tid, "managerDecision": op.label()}),
            );
            ok_json(json!({
                "taskId": tid,
                "decision": op.label(),
                "deliveryEventId": event_id,
                "deliveryVersion": next_version,
                "replayed": false
            }))
        }
    }
}

pub(super) fn op_task_accept(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    op_task_manager_decision(ctx, true)
}

pub(super) fn op_task_reject(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    op_task_manager_decision(ctx, false)
}

pub(super) fn op_task_inspect(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let t = ctx.rt.get_task(tid).ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {tid}"),
        )
    })?;
    let now = chrono::Utc::now();
    let calc_idle_secs = |ts_str: &str| -> i64 {
        chrono::DateTime::parse_from_rfc3339(ts_str)
            .map(|dt| {
                now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0)
            })
            .unwrap_or(0)
    };
    let (is_active, is_queued, children_obs) = {
        let st = ctx.rt.read_state();
        let active = st.active.contains(tid);
        let queued = st.queue.iter().any(|q| q == tid);
        let kids: Vec<Value> = st
            .tasks
            .values()
            .filter(|c| !c.archived && c.parent_task_id.as_deref() == Some(tid))
            .map(|c| {
                let c_blocked_reason = c
                    .pending_approval
                    .as_ref()
                    .map(|p| p.reason.as_str())
                    .or_else(|| c.error.as_ref().map(|e| e.message.as_str()))
                    .or(c.waiting_question.as_deref());
                json!({
                    "taskId": c.task_id,
                    "title": c.title,
                    "subagentRole": c.subagent_role,
                    "agentKey": c.agent_key,
                    "status": c.status,
                    "stage": c.stage,
                    "deliveryEventId": c.checkpoint.as_ref().map(|checkpoint| checkpoint.checkpoint_id.as_str()),
                    "deliveryVersion": c.delivery_version,
                    "requiresManagerAcceptance": c.requires_manager_acceptance,
                    "isActivelyRunning": st.active.contains(&c.task_id),
                    "isQueued": st.queue.iter().any(|q| q == &c.task_id),
                    "idleSeconds": calc_idle_secs(&c.updated_at),
                    "blockedReason": c_blocked_reason,
                })
            })
            .collect();
        (active, queued, kids)
    };
    let recent_steps: Vec<Value> = ctx
        .rt
        .read_task_journal_tail(tid, 40)
        .into_iter()
        .filter(|e| {
            matches!(
                e.kind.as_str(),
                "tool.call"
                    | "tool.result"
                    | "model.text"
                    | "task.error"
                    | "task.blocked"
                    | "approval.requested"
                    | "checkpoint.saved"
            )
        })
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|e| {
            json!({
                "seq": e.seq,
                "ts": e.ts,
                "kind": e.kind,
                "name": e.data.get("name"),
                "ok": e.data.get("ok"),
                "summary": e.data.get("output")
                    .or_else(|| e.data.get("text"))
                    .or_else(|| e.data.get("reason"))
                    .or_else(|| e.data.get("message"))
                    .and_then(Value::as_str)
                    .map(|s| s.chars().take(180).collect::<String>()),
            })
        })
        .collect();
    let blocked_reason = t
        .snapshot
        .pending_approval
        .as_ref()
        .map(|p| p.reason.as_str())
        .or_else(|| t.snapshot.error.as_ref().map(|e| e.message.as_str()))
        .or(t.snapshot.waiting_question.as_deref());
    let mut dynamic_actions: Vec<&'static str> = Vec::new();
    if t.snapshot.pending_approval.is_some() {
        dynamic_actions.extend(["approval.approve", "approval.reject"]);
    }
    for op_entry in t.available_operations.iter().filter(|o| o.enabled) {
        match op_entry.op {
            ha_operators::fsm::TaskOp::Steer => dynamic_actions.push("task.steer"),
            ha_operators::fsm::TaskOp::Resume => dynamic_actions.push("task.resume"),
            ha_operators::fsm::TaskOp::Stop => dynamic_actions.push("task.stop"),
            ha_operators::fsm::TaskOp::Close => dynamic_actions.push("task.close"),
            _ => {}
        }
    }
    let mut out = json!(t);
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "liveObservation".into(),
            json!({
                "isActivelyRunning": is_active,
                "isQueued": is_queued,
                "isBlocked": matches!(t.snapshot.status, ha_types::TaskStatus::Blocked | ha_types::TaskStatus::Waiting),
                "idleSeconds": calc_idle_secs(&t.snapshot.updated_at),
                "blockedReason": blocked_reason,
                "recentSteps": recent_steps,
                "children": children_obs,
                "availableActions": dynamic_actions,
            }),
        );
    }
    ok_json(out)
}

pub(super) fn op_task_handoff(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let existing = ctx.rt.get_task(tid).ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {tid}"),
        )
    })?;
    let to = ctx.args.trimmed_or("toOwner", DEFAULT_CEO_AGENT_KEY);
    let stage: TaskStage = ctx.args.parse("stage").unwrap_or(TaskStage::ReadyForReview);
    let reason = ctx.args.str("reason");
    let manager_advisory = ctx
        .rt
        .detect_unproductive_handoff_advisory(tid, ctx.holder, to);
    let epoch = existing.snapshot.owner_epoch;
    let s = task_handoff_op(
        &ctx.rt.store,
        tid,
        ctx.holder,
        to,
        epoch,
        stage,
        reason,
        None,
    )
    .map_err(|e| e.to_string())?;
    ctx.rt.cache_task_snapshot(tid, s.clone());
    ctx.rt.broadcast_update(
        "task.updated",
        json!({ "taskId": tid, "handedTo": to, "stage": stage }),
    );
    if let Some(ref adv) = manager_advisory {
        let mgr = ctx
            .rt
            .try_resolve_origin_initiator(&s)
            .map_err(|e| e.to_string())?;
        if let Err(err) = ctx.rt.send_agent_comm(
            "framework-manager-advisory",
            &mgr,
            &format!("无进展往返提醒（{}）", s.title),
            adv,
        ) {
            eprintln!(
                "[ha-runtime][task.handoff] failed to send manager advisory for {tid} to {mgr}: {err}"
            );
        }
    }
    if matches!(stage, TaskStage::Executing | TaskStage::Dispatching) {
        if !ctx.rt.defer_requeue_if_active(tid) {
            ctx.rt.enqueue(tid).map_err(|e| e.to_string())?;
        }
    } else if stage == TaskStage::ReadyForReview {
        let _ = ctx.rt.inspect_task_anomalies();
    }
    match manager_advisory {
        Some(adv) => ok_json(json!({ "task": s, "managerAdvisory": adv })),
        None => ok_json(s),
    }
}

pub(super) fn op_task_resume(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let new_dir = ctx.args.trimmed("directive");
    let existing = ctx.rt.get_task(tid).ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {tid}"),
        )
    })?;
    let previous_status = existing.snapshot.status;
    let is_manager = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false)
        .can_force_reopen_or_resume;
    if is_manager {
        if let Some(ref target_proj) = existing.snapshot.project_id {
            let _ = ctx
                .rt
                .clear_project_internal_subrole_pauses(target_proj, true);
        }
    }
    let resume_res = if is_manager
        && (existing.snapshot.archived
            || existing.snapshot.stage == Some(TaskStage::Closed)
            || existing.snapshot.status.is_terminal())
    {
        if existing.snapshot.archived {
            ctx.rt
                .set_task_archived(tid, false)
                .map_err(|e| e.to_string())?;
        }
        ctx.rt.reopen_task_by_actor(tid, ctx.holder)
    } else {
        ctx.rt.resume_task_by_actor(tid, ctx.holder)
    };
    resume_res.map_err(|e| e.to_string())?;
    if let Some(d) = new_dir {
        let mut upd = BTreeMap::new();
        upd.insert("directive".into(), Value::String(d.to_string()));
        upd.insert("stage".into(), Value::String("executing".into()));
        ctx.rt.persist_task_update(tid, upd).map_err(|e| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("task.resume 更新指令失败：{e}"),
            )
        })?;
    }
    ok_json(json!({ "resumed": true, "taskId": tid, "previousStatus": previous_status }))
}

pub(super) fn op_task_update(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let tid = ctx.args.trimmed_or("taskId", ctx.task_id).to_string();
        let title = ctx.args.trimmed("title").map(String::from);
        let progress_note = ctx.args.str("progressNote").map(String::from);
        let directive = ctx.args.trimmed("directive").map(String::from);
        let stage = ctx.args.trimmed("stage").map(String::from);
        let delivery_mode = ctx
            .args
            .alias_trimmed(&["deliveryMode", "delivery_mode"])
            .map(String::from);

        let out = crate::subjects::s4_execution::mutate_task_via_chip(
            ctx.rt,
            &tid,
            ctx.task_id,
            ctx.holder,
            title.as_deref(),
            progress_note.as_deref(),
            directive.as_deref(),
            stage.as_deref(),
            delivery_mode.as_deref(),
        )
        .await?;
        ok_json(out)
    })
}

pub(super) fn op_task_set_title(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        if !ha_operators::fsm::lookup_role_policy_for_key(
            ctx.holder,
            ctx.snap.subagent_role,
            ctx.snap.is_design_member(),
        )
        .can_emit_user_chat
        {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                "task.set_title 仅允许交互 Agent 或全局 CEO 调用。",
            ));
        }
        let tid = ctx
            .args
            .trimmed("taskId")
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.task_id)
            .to_string();
        let raw_title = ctx.args.trimmed("title").unwrap_or("");
        let clean_title = ha_operators::intake_op::sanitize_requirement_title(raw_title)
            .map_err(|msg| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    &msg,
                )
            })?;
        let session_title = ctx
            .args
            .alias_trimmed(&["sessionTitle", "session_title"])
            .and_then(|s| ha_operators::intake_op::sanitize_requirement_title(s).ok());

        crate::subjects::s4_execution::mutate_task_via_chip(
            ctx.rt,
            &tid,
            ctx.task_id,
            ctx.holder,
            Some(&clean_title),
            None,
            None,
            None,
            None,
        )
        .await?;

        if let Some(proj_id) = ctx
            .rt
            .get_task(&tid)
            .and_then(|t| t.snapshot.project_id)
            .filter(|pid| !pid.trim().is_empty() && !ha_types::is_global_project(pid))
        {
            let preferred = session_title.as_deref().unwrap_or(&clean_title);
            let _ = ctx.rt.auto_rename_project_if_unlocked(&proj_id, preferred);
        }

        ok_json(json!({
            "ok": true,
            "taskId": tid,
            "title": clean_title,
        }))
    })
}

pub(super) fn op_plan_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_tid = ctx
        .args
        .trimmed("taskId")
        .filter(|tid| ctx.rt.get_task(tid).is_some())
        .unwrap_or(ctx.task_id);
    let parsed: Vec<ha_types::PlanStep> = ctx
        .args
        .raw("steps")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    let title = item.get("title")?.as_str()?.to_string();
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or_else(|| format!("step-{}", i + 1));
                    let status = item
                        .get("status")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or(ha_types::PlanStepStatus::Pending);
                    Some(ha_types::PlanStep {
                        id,
                        title,
                        status,
                        previous_title: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let focus = ctx.args.trimmed("focus");
    if let Some(f) = focus {
        ctx.rt.set_task_live_focus(target_tid, f);
    }
    let t = ctx
        .rt
        .update_task_plan_steps(target_tid, parsed)
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "ok": true, "focus": focus, "planSteps": t.snapshot.plan_steps }))
}

