use super::{err_outcome, err_text, ok_payload, BoxToolFuture, DispatchArgsExt, KernelToolCtx};
use ha_operators::fsm::AgentErrorCode;
use ha_operators::task_ops::task_handoff_op;
use ha_types::{JournalSink, TaskStage};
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
                let st = ctx.rt.read_scheduler();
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
                .any(|e| {
                    ha_operators::runtime_wire_op::is_task_recovery_attempt_journal_kind(
                        e.kind.as_str(),
                    )
                });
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
            ok_payload(json!({"taskId": tid, "decision": op.label(), "replayed": true}))
        }
        ManagerHandoffVerdict::ReplayWakeDependents => {
            if let Some(fresh) = fresh_opt {
                ctx.rt.cache_task_snapshot(tid, fresh);
            }
            ctx.rt
                .wake_dependency_dependents(tid)
                .map_err(|e| e.to_string())?;
            ok_payload(json!({"taskId": tid, "decision": op.label(), "replayed": true}))
        }
        ManagerHandoffVerdict::ReplayRequeueRejected => {
            if let Some(fresh) = fresh_opt {
                ctx.rt.cache_task_snapshot(tid, fresh);
            }
            ctx.rt.enqueue(tid).map_err(|e| e.to_string())?;
            ok_payload(json!({"taskId": tid, "decision": op.label(), "replayed": true}))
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
            ctx.rt.reconcile_plan_steps_on_terminal(tid, "succeeded");
            ctx.rt
                .wake_dependency_dependents(tid)
                .map_err(|e| e.to_string())?;
            ctx.rt.broadcast_update(
                "task.updated",
                json!({"taskId": tid, "managerDecision": op.label()}),
            );
            ok_payload(json!({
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
            ok_payload(json!({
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
        err_text(
            AgentErrorCode::ResourceNotFound,
            &format!(
                "unknown task: {tid}（该 taskId 不存在或非当前集群有效任务，请勿重复重试此 ID；请先调用 swarm.list 查看当前真实任务列表）"
            ),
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
        let st = ctx.rt.read_scheduler();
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
            ha_operators::runtime_wire_op::is_task_inspect_step_journal_kind(e.kind.as_str())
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
    ok_payload(out)
}

pub(super) fn op_task_handoff(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let existing = ctx.rt.get_task(tid).ok_or_else(|| {
        err_text(AgentErrorCode::ResourceNotFound, &format!("unknown task: {tid}"))
    })?;
    let to = ctx.args.trimmed("toOwner").ok_or_else(|| {
        err_text(
            AgentErrorCode::InvalidInput,
            "task.handoff 缺少必填参数 toOwner（禁止缺省默认移交给 global:ceo）。",
        )
    })?;
    let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
    let target_role = ha_types::ConsoleAgentRole::from_agent_key(to);
    let caller_proj_raw = ha_types::project_id_from_agent_key(ctx.holder);
    let caller_proj = if !caller_proj_raw.is_empty() {
        caller_proj_raw
    } else {
        ctx.snap.project_id.as_deref().unwrap_or("")
    };
    let target_proj_raw = ha_types::project_id_from_agent_key(to);
    let handoff_route = ha_operators::fsm::evaluate_comm_send_route(
        ha_operators::fsm::CommSendRouteFacts {
            is_cross_project: !target_proj_raw.is_empty() && target_proj_raw != caller_proj,
            caller_role,
            target_role,
            auto_fix: false,
            caller_is_subagent: ctx.snap.policy_subagent_role().is_some(),
            caller_project_is_global: ha_types::is_global_project(caller_proj),
        },
    );
    let mut advisory_warnings: Vec<String> = Vec::new();
    if handoff_route.disposition
        == ha_operators::fsm::CommSendTargetDisposition::DenyNonExplicitToCeo
    {
        let explicit_key = if !caller_proj.is_empty() {
            ha_types::default_explicit_agent_for_project(caller_proj)
        } else {
            "本项目显式 Agent".to_string()
        };
        let warn = format!(
            "CEO 升级提示：{} 直接向 global:ceo 移交任务（建议同步抄送 @{explicit_key}）。",
            ctx.holder
        );
        eprintln!("[task.handoff][advisory] {warn}");
        advisory_warnings.push(warn);
    }
    let stage: TaskStage = ctx.args.parse("stage").unwrap_or(TaskStage::ReadyForReview);
    let reason = ctx.args.str("reason");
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
    if matches!(stage, TaskStage::Executing | TaskStage::Dispatching) {
        if !ctx.rt.defer_requeue_if_active(tid) {
            ctx.rt.enqueue(tid).map_err(|e| e.to_string())?;
        }
    } else if stage == TaskStage::ReadyForReview {
        let delivery_event_id = format!("handoff_ready_for_review:{}:{}", s.task_id, s.owner_epoch);
        let notice = format!(
            "[待验收任务] 任务「{}」（`{}`）已移交至等待验收，请验收或继续处理。",
            s.title, s.task_id
        );
        let delivered = ctx.rt.wake_idle_ticket_holder_for_delivery_ex_preferred(
            to,
            s.project_id.as_deref(),
            "task_handoff_ready_for_review",
            &notice,
            Some(&delivery_event_id),
            false,
            s.origin_task_id.as_deref(),
        );
        if !delivered {
            eprintln!(
                "ERROR: no active delivery route for ready_for_review handoff {} to {} (delivery {})",
                s.task_id, to, delivery_event_id
            );
        }
        if !delivered {
            ctx.rt.ensure_ready_for_review_continuation(&s);
        }
        if let Err(err) = ctx.rt.wake_dependency_dependents(&s.task_id) {
            eprintln!(
                "ERROR: wake_dependency_dependents failed for ready_for_review handoff {}: {err}",
                s.task_id
            );
        }
        if let Some(pid) = s.parent_task_id.as_deref() {
            ctx.rt.flush_parent_coalesced_wake_if_last_child(pid);
        }
    }
    if advisory_warnings.is_empty() {
        ok_payload(s)
    } else {
        let mut payload = serde_json::to_value(&s).unwrap_or_else(|e| {
            eprintln!("[task.handoff] serialize snapshot failed: {e}");
            json!({ "taskId": s.task_id })
        });
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("advisoryWarnings".into(), json!(advisory_warnings));
        }
        ok_payload(payload)
    }
}

pub(super) fn op_task_resume(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let new_dir = ctx.args.trimmed("directive");
    let existing = ctx.rt.get_task(tid).ok_or_else(|| {
        err_text(AgentErrorCode::ResourceNotFound, &format!("unknown task: {tid}"))
    })?;
    let previous_status = existing.snapshot.status;
    let is_manager = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false)
        .can_force_reopen_or_resume;
    if is_manager {
        if let Some(ref target_proj) = existing.snapshot.project_id {
            drop(
                ctx.rt
                    .clear_project_internal_subrole_pauses(target_proj, true),
            );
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
            err_text(
                AgentErrorCode::OperationFailed,
                &format!("task.resume 更新指令失败：{e}"),
            )
        })?;
    }
    ok_payload(json!({ "resumed": true, "taskId": tid, "previousStatus": previous_status }))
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
            .opt_str_any(&["deliveryMode", "delivery_mode"])
            .map(String::from);

        let out = crate::task_lifecycle::mutate_task_via_chip(
            ctx.rt,
            (&tid, ctx.task_id, ctx.holder),
            crate::task_lifecycle::TaskMutateChipPatch {
                title: title.as_deref(),
                progress_note: progress_note.as_deref(),
                directive: directive.as_deref(),
                stage: stage.as_deref(),
                delivery_mode: delivery_mode.as_deref(),
            },
        )
        .await?;
        ok_payload(out)
    })
}

pub(super) fn op_task_set_title(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        if !ha_operators::fsm::lookup_role_policy_for_key(
            ctx.holder,
            ctx.snap.policy_subagent_role(),
            ctx.snap.is_design_member(),
        )
        .can_emit_user_chat
        {
            return err_outcome(
                AgentErrorCode::RoleToolNotAllowed,
                "task.set_title 仅允许交互 Agent、全局 CEO 或技术大师调用。",
            );
        }
        let tid = ctx
            .args
            .trimmed("taskId")
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.task_id)
            .to_string();
        let raw_title = ctx.args.trimmed("title").unwrap_or("");
        let clean_title = ha_operators::intake_op::sanitize_requirement_title(raw_title)
            .map_err(|msg| err_text(AgentErrorCode::InvalidInput, &msg))?;
        let session_title = ctx
            .args
            .opt_str_any(&["sessionTitle", "session_title"])
            .and_then(|s| ha_operators::intake_op::sanitize_requirement_title(s).ok());

        crate::task_lifecycle::mutate_task_via_chip(
            ctx.rt,
            (&tid, ctx.task_id, ctx.holder),
            crate::task_lifecycle::TaskMutateChipPatch {
                title: Some(&clean_title),
                ..Default::default()
            },
        )
        .await?;

        if let Some(task) = ctx.rt.get_task(&tid) {
            if crate::KernelRuntime::can_auto_rename_project_from_task(&task.snapshot) {
                if let Some(proj_id) = task
                    .snapshot
                    .project_id
                    .filter(|pid| !pid.trim().is_empty() && !ha_types::is_global_project(pid))
                {
                    let preferred = session_title.as_deref().unwrap_or(&clean_title);
                    let _ignored = ctx.rt.auto_rename_project_if_unlocked(&proj_id, preferred);
                }
            }
        }

        ok_payload(json!({
            "ok": true,
            "taskId": tid,
            "title": clean_title,
        }))
    })
}

pub(super) fn op_task_update_goal(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let role_policy = ha_operators::fsm::lookup_role_policy_for_key(
            ctx.holder,
            ctx.snap.policy_subagent_role(),
            ctx.snap.is_design_member(),
        );
        let perm = ha_operators::fsm::evaluate_task_update_goal_permission(
            ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
            role_policy.can_emit_user_chat,
            ctx.snap.policy_subagent_role().is_some(),
        );
        if perm != ha_operators::fsm::TaskUpdateGoalPermission::Allow {
            return err_outcome(
                AgentErrorCode::RoleToolNotAllowed,
                "task.update_goal 仅允许交互 Agent、全局 CEO、技术大师或 Implicit 编排器调用。",
            );
        }
        let tid = ctx
            .args
            .trimmed("taskId")
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.task_id)
            .to_string();
        let raw_mode = ctx.args.trimmed_or("mode", "append");
        let (requested_mode, is_reopen_append) =
            ha_operators::fsm::goal_update_plan_op::parse_goal_update_mode(raw_mode);
        let confirm_full_pivot = ctx.args.bool_or("confirmFullGoalPivot", false);
        let goal_id = ctx
            .args
            .trimmed("goalId")
            .map(ha_types::normalize_goal_short_tag)
            .filter(|s| !s.is_empty());
        let target_snap = ctx
            .rt
            .get_task(&tid)
            .map(|p| p.snapshot)
            .unwrap_or_else(|| ctx.snap.clone());
        let existing_title = target_snap.title.trim();
        let title_is_placeholder =
            existing_title.is_empty() || existing_title.starts_with("新需求");
        let exec_plan = ha_operators::fsm::goal_update_plan_op::evaluate_goal_update_execution_plan(
            ha_operators::fsm::goal_update_plan_op::GoalUpdateExecutionInput {
                requested_mode,
                has_goal_id: goal_id.is_some(),
                confirm_full_pivot,
                is_reopen_append,
                title_is_placeholder,
                in_live_turn_same_task: ctx.in_live_turn_loop && tid == ctx.task_id,
            },
        );
        let goal_status = ctx
            .args
            .trimmed("goalStatus")
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| exec_plan.default_active_status.then(|| "active".to_string()));
        let base_checkpoint_id = ctx
            .args
            .trimmed("baseCheckpointId")
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let goal_base = ctx
            .args
            .trimmed("goal")
            .or_else(|| ctx.args.trimmed("summary"))
            .or_else(|| ctx.args.trimmed("text"))
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let (gid, gst) = (goal_id.as_deref()?, goal_status.as_deref()?);
                Some(format!("更新目标 {gid} 状态为 {gst}"))
            })
            .ok_or_else(|| err_text(AgentErrorCode::InvalidInput, "task.update_goal 需要非空 goal 参数"))?;
        let goal = match base_checkpoint_id.as_deref() {
            Some(cid) => format!("{goal_base} (baseCheckpoint={cid})"),
            None => goal_base,
        };
        let linked_task_ids = ctx.args.str_vec("linkedTaskIds");
        ha_operators::goal_patch_op::validate_portfolio_goal_patch_links(
            &target_snap.goal_patches,
            goal_id.as_deref(),
            &linked_task_ids,
            confirm_full_pivot,
        )
        .map_err(|m| err_text(AgentErrorCode::InvalidInput, &m))?;

        let pivot_review_advisory = if exec_plan.demoted_unconfirmed_replace {
            let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(&tid));
            let main_proj = crate::turn_loop::context::project_shared_main_session_directive(
                &target_snap,
                &entries,
                false,
            );
            let scoped_entries = main_proj.last_close_seq.map_or(entries.as_slice(), |cs| {
                let pos = entries.partition_point(|e| e.seq <= cs);
                &entries[pos..]
            });
            let active_root = ha_operators::goal_patch_op::resolve_active_round_root_goal(
                &target_snap.directive,
                &entries,
                main_proj.last_close_seq,
            );
            let root_for_traj = if !active_root.is_empty() {
                active_root.as_str()
            } else {
                target_snap.directive.as_str()
            };
            let patches_for_traj = main_proj
                .goal_patches_override
                .as_ref()
                .map(|(p, _)| p.as_slice())
                .unwrap_or(&target_snap.goal_patches);
            let human_steerings =
                ha_operators::goal_patch_op::extract_human_steering_trajectory(scoped_entries);
            let trajectory = ha_operators::goal_patch_op::format_goal_trajectory_context(
                root_for_traj,
                patches_for_traj,
                &human_steerings,
            );
            Some(format!(
                "【主条款保护：已自动降级为 mode=\"append\"】本次 mode=\"replace\" 未显式传 confirmFullGoalPivot=true（已按软性管理放行，未做硬拦截，主条款保持不变）。请立即对照以下完整路径核实：\n{trajectory}\n若确需推翻主条款，必须先经用户二次确认后重新传 mode=\"replace\", confirmFullGoalPivot=true！"
            ))
        } else {
            None
        };

        let title = ctx
            .args
            .trimmed("title")
            .filter(|_| exec_plan.should_apply_title)
            .map(String::from);

        let updated = ctx
            .rt
            .amend_task_goal_portfolio(
                &tid,
                (exec_plan.effective_mode, &goal, title.as_deref()),
                ha_types::GoalPortfolioPatchMeta {
                    goal_id: goal_id.clone(),
                    goal_status: goal_status.clone(),
                    linked_task_ids: linked_task_ids.clone(),
                },
                Vec::new(),
                (None, false),
            )
            .await
            .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e.to_string()))?;

        let project_id = updated
            .snapshot
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| ctx.caller_project_id());
        // Board-native goal update: record on the Scoped Board without forcing cold compaction.
        // Compaction remains strictly physical-window-pressure-driven or explicit checkpoint.save.
        let board_root = updated
            .snapshot
            .parent_task_id
            .as_deref()
            .or(Some(tid.as_str()));
        let goal_id_tag = goal_id.as_deref().unwrap_or("goal:root");
        let goal_status_tag = goal_status.as_deref().unwrap_or("active");
        let board_text = format!(
            "[目标更新 {goal_id_tag} · {goal_status_tag} · {}] {goal}",
            exec_plan.effective_mode.as_str()
        );
        if let Err(err) = ctx.rt.post_scoped_board_message(
            crate::swarm_board::ScopedBoardPostInput {
                project_id,
                root_task_id: board_root,
                ticket_id: updated.snapshot.ticket_id.as_deref(),
                from_task_id: Some(&tid),
                from_name: &updated.snapshot.title,
                from_role: ctx.holder,
                kind: "post",
                text: &board_text,
                explicit_mentions: &[],
                issuer: Some(ctx.holder),
                goal: Some(&goal),
                outcome: Some(goal_status_tag),
                is_cross_project_ticket: false,
                wake_targets: false,
            },
        ) {
            eprintln!("[task.update_goal] scoped board post failed task={tid}: {err}");
        }
        let inflight_tasks = ctx.rt.collect_project_inflight_tasks(&tid, project_id);
        let inflight_ids: Vec<String> = inflight_tasks.iter().map(|t| t.task_id.clone()).collect();
        let (exec_jobs, browser_sessions) =
            ctx.rt.collect_project_active_resources(&inflight_ids, &tid);

        let mut receipt = ha_operators::fsm::build_goal_update_receipt(
            &tid,
            exec_plan.effective_mode.as_str(),
            updated.snapshot.active_goal_patch_seq,
            &updated.snapshot.title,
            &inflight_tasks,
            &exec_jobs,
            &browser_sessions,
        );
        if let Some(obj) = receipt.as_object_mut() {
            if exec_plan.demoted_unconfirmed_replace {
                obj.insert("demotedToAppend".into(), Value::Bool(true));
            }
            if let Some(ref gid) = goal_id {
                obj.insert("goalId".into(), Value::String(gid.clone()));
            }
            if let Some(ref gst) = goal_status {
                obj.insert("goalStatus".into(), Value::String(gst.clone()));
            }
            if !linked_task_ids.is_empty() {
                obj.insert("linkedTaskIds".into(), json!(linked_task_ids));
            }
            let active_goals = ha_operators::goal_patch_op::active_portfolio_goal_ids(
                &updated.snapshot.goal_patches,
            );
            if !active_goals.is_empty() {
                obj.insert("activePortfolioGoals".into(), json!(active_goals));
            }
        }
        if let (Some(advisory), Some(obj)) = (pivot_review_advisory, receipt.as_object_mut()) {
            obj.insert("pivotReviewAdvisory".into(), Value::String(advisory));
        }
        ok_payload(receipt)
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
                    let step = ha_config::JsonOpArgs(item);
                    let title = step.opt_str("title")?.to_string();
                    let id = step
                        .opt_str("id")
                        .map(String::from)
                        .unwrap_or_else(|| format!("step-{}", i + 1));
                    let status = step
                        .parse("status")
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
    ok_payload(json!({ "ok": true, "focus": focus, "planSteps": t.snapshot.plan_steps }))
}

fn is_midflight_manager_for_task(
    caller_holder: &str,
    caller_subagent_role: Option<ha_types::SubagentRole>,
    caller_task_id: &str,
    target: &ha_types::TaskSnapshot,
) -> bool {
    let is_owner_link = target.parent_task_id.as_deref() == Some(caller_task_id)
        || target.creator_id.as_deref() == Some(caller_holder);
    if is_owner_link {
        return true;
    }
    let caller_can_force = ha_operators::fsm::lookup_role_policy_for_key(caller_holder, caller_subagent_role, false)
        .can_force_reopen_or_resume;
    if !caller_can_force {
        return false;
    }
    let Ok(caller) = ha_types::parse_canonical_agent_key(caller_holder) else {
        return false;
    };
    let target_proj: Option<String> = target
        .project_id
        .as_deref()
        .map(|p| ha_types::canonical_project_id(p).to_string())
        .or_else(|| {
            target
                .agent_key
                .as_deref()
                .and_then(|k| ha_types::parse_canonical_agent_key(k).ok())
                .map(|p| p.project_id)
        });
    target_proj.as_deref() == Some(caller.project_id.as_str())
}

fn parse_dependency_requirements_map(
    raw_opt: Option<&Value>,
) -> Result<Option<BTreeMap<String, ha_types::DependencyRequirement>>, String> {
    let Some(raw) = raw_opt else {
        return Ok(None);
    };
    let obj = raw
        .as_object()
        .ok_or_else(|| "dependencyRequirements 必须是对象映射".to_string())?;
    let mut parsed = BTreeMap::new();
    for (dep_id, val) in obj {
        let s = val
            .as_str()
            .ok_or_else(|| format!("dependencyRequirements.{dep_id} 必须是字符串"))?;
        let normalized = s.trim().to_ascii_lowercase();
        let req = ha_operators::dag_sched_op::parse_dependency_requirement(&normalized).ok_or_else(|| {
            format!(
                "dependencyRequirements.{dep_id} 非法值 `{normalized}`，仅允许 submitted/accepted/verified/legacySuccess"
            )
        })?;
        parsed.insert(dep_id.trim().to_string(), req);
    }
    Ok(Some(parsed))
}

pub(super) fn op_swarm_rewire(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    use ha_operators::dag_sched_op::{
        evaluate_swarm_rewire_admission, plan_swarm_rewire_depends_on, SwarmRewireAdmissionAction,
        SwarmRewireAdmissionFacts,
    };
    let target_tid = ctx.args.req_str("taskId")?.trim().to_string();
    let target_snap = ctx
        .rt
        .get_task(&target_tid)
        .ok_or_else(|| {
            err_text(
                AgentErrorCode::ResourceNotFound,
                &format!("unknown task: {target_tid}"),
            )
        })?
        .snapshot;
    ha_operators::fsm::validate_swarm_send_task_scope(
        ctx.holder,
        ctx.snap.policy_subagent_role().is_some(),
        &target_snap,
    )?;

    let has_replace_deps = ctx.call.arguments.contains_key("dependsOn");
    let replace_deps_vec = if has_replace_deps {
        Some(ctx.args.str_vec("dependsOn"))
    } else {
        None
    };
    let add_deps = ctx.args.str_vec("addDependsOn");
    let remove_deps = ctx.args.str_vec("removeDependsOn");
    let req_updates =
        parse_dependency_requirements_map(ctx.args.raw("dependencyRequirements"))
            .map_err(|m| err_text(AgentErrorCode::InvalidInput, &m))?;
    let mutates_depends_on =
        has_replace_deps || !add_deps.is_empty() || !remove_deps.is_empty() || req_updates.is_some();
    let new_directive = ctx.args.trimmed("directive").filter(|s| !s.is_empty());
    let new_title = ctx.args.trimmed("title").filter(|s| !s.is_empty());
    let reason = ctx.args.trimmed("reason").filter(|s| !s.is_empty());
    let mutates_directive_or_title = new_directive.is_some() || new_title.is_some();

    let is_manager = is_midflight_manager_for_task(ctx.holder, ctx.snap.policy_subagent_role(), ctx.task_id, &target_snap);
    let is_running = target_snap.status == ha_types::TaskStatus::Running
        || ctx.rt.read_scheduler().active.contains(&target_tid);
    let action = evaluate_swarm_rewire_admission(SwarmRewireAdmissionFacts {
        is_archived: target_snap.archived,
        is_closed: target_snap.stage == Some(TaskStage::Closed),
        is_terminal: target_snap.status.is_terminal(),
        is_manager,
        is_running,
        mutates_depends_on,
        mutates_directive_or_title,
    })
    .map_err(|m| err_text(AgentErrorCode::InvalidInput, &m))?;

    match action {
        SwarmRewireAdmissionAction::Allow => {}
        SwarmRewireAdmissionAction::RejectTerminal => {
            return Err(err_text(
                AgentErrorCode::TaskTerminalMutationForbidden,
                &format!("任务 `{target_tid}` 已归档、关闭或处于终态，不可调整任务图。"),
            ));
        }
        SwarmRewireAdmissionAction::RejectUnauthorized => {
            return Err(err_text(
                AgentErrorCode::CrossProjectAccessDenied,
                &format!("当前角色无权调整任务 `{target_tid}` 的任务图。"),
            ));
        }
        SwarmRewireAdmissionAction::RejectRunningDepMutation => {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!(
                    "任务 `{target_tid}` 正在运行中，禁止直接改写 dependsOn；请优先调用 swarm.send(taskId=\"{target_tid}\", deliveryMode=\"steer\") 原地纠偏，仅在无法挽救时再调用 swarm.stop 停止重排。"
                ),
            ));
        }
        SwarmRewireAdmissionAction::RejectEmptyMutation => {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "swarm.rewire 至少需要提供 dependsOn / addDependsOn / removeDependsOn / dependencyRequirements / directive / title 之一。",
            ));
        }
    }

    let (next_deps, next_reqs) = if mutates_depends_on {
        let tasks_snapshot = ctx.rt.read_scheduler().tasks.clone();
        plan_swarm_rewire_depends_on(
            (&target_snap.depends_on, &target_snap.dependency_requirements),
            (replace_deps_vec.as_deref(), &add_deps, &remove_deps),
            req_updates.as_ref(),
            &target_tid,
            &tasks_snapshot,
        )
        .map_err(|m| err_text(AgentErrorCode::InvalidInput, &m))?
    } else {
        (
            target_snap.depends_on.clone(),
            target_snap.dependency_requirements.clone(),
        )
    };

    let mut upd = BTreeMap::new();
    if mutates_depends_on {
        upd.insert("dependsOn".into(), json!(next_deps));
        let req_map: serde_json::Map<String, Value> = next_reqs
            .iter()
            .map(|(k, v)| {
                let s = serde_json::to_value(v).unwrap_or(Value::String("legacySuccess".into()));
                (k.clone(), s)
            })
            .collect();
        upd.insert("dependencyRequirements".into(), Value::Object(req_map));
    }
    if let Some(dir) = new_directive {
        upd.insert("directive".into(), Value::String(dir.to_string()));
    }
    if let Some(t) = new_title {
        upd.insert("title".into(), Value::String(t.to_string()));
    }
    if let Some(r) = reason {
        upd.insert("progressNote".into(), Value::String(format!("DAG 调整：{r}")));
    }

    ctx.rt
        .persist_task_update(&target_tid, upd)
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &format!("swarm.rewire 持久化失败：{e}")))?;

    let was_blocked = target_snap.status == ha_types::TaskStatus::Blocked;
    if was_blocked && mutates_depends_on {
        ctx.rt
            .ensure_delivery_queued(&target_tid)
            .map_err(|e| err_text(AgentErrorCode::OperationFailed, &format!("swarm.rewire 恢复入队失败：{e}")))?;
    }

    ctx.rt.notify_dag_reevaluation(&target_tid, "task_rewired");
    ctx.rt.drain_queue();
    ctx.rt.post_swarm_division_of_labor_roster(
        &target_tid,
        ctx.task_id,
        &ctx.snap.title,
        "leader",
        "DAG 分工重排更新",
    );

    let rebuilt = ctx.rt.get_task(&target_tid).ok_or_else(|| {
        err_text(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown task after rewire: {target_tid}"),
        )
    })?;
    ok_payload(json!({
        "rewired": true,
        "taskId": target_tid,
        "dependsOn": next_deps,
        "dependencyRequirements": rebuilt.snapshot.dependency_requirements,
        "status": rebuilt.snapshot.status,
    }))
}

pub(super) fn op_swarm_stop(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        use ha_operators::dag_sched_op::{
            evaluate_swarm_stop_admission, SwarmStopAdmissionAction, SwarmStopAdmissionFacts,
        };
        let target_tid = ctx.args.req_str("taskId")?.trim().to_string();
        let reason = ctx.args.req_str("reason")?.trim().to_string();
        let cascade = ctx.args.bool_or("cascadeQueuedDependents", false);

        let target_snap = ctx
            .rt
            .get_task(&target_tid)
            .ok_or_else(|| {
                err_text(
                    AgentErrorCode::ResourceNotFound,
                    &format!("unknown task: {target_tid}"),
                )
            })?
            .snapshot;
        ha_operators::fsm::validate_swarm_send_task_scope(
            ctx.holder,
            ctx.snap.policy_subagent_role().is_some(),
            &target_snap,
        )?;

        let is_manager = is_midflight_manager_for_task(ctx.holder, ctx.snap.policy_subagent_role(), ctx.task_id, &target_snap);
        let action = evaluate_swarm_stop_admission(SwarmStopAdmissionFacts {
            is_self_task: target_tid == ctx.task_id,
            is_manager,
            is_archived_or_closed_or_terminal: target_snap.archived
                || target_snap.stage == Some(TaskStage::Closed)
                || target_snap.status.is_terminal(),
        })
        .map_err(|m| err_text(AgentErrorCode::InvalidInput, &m))?;

        match action {
            SwarmStopAdmissionAction::Allow => {}
            SwarmStopAdmissionAction::RejectSelfStop => {
                return Err(err_text(
                    AgentErrorCode::InvalidInput,
                    "swarm.stop 禁止停止当前正在执行的自身任务；如需交回请调用 turn.end。",
                ));
            }
            SwarmStopAdmissionAction::RejectUnauthorized => {
                return Err(err_text(
                    AgentErrorCode::CrossProjectAccessDenied,
                    &format!("当前角色无权停止任务 `{target_tid}`。"),
                ));
            }
            SwarmStopAdmissionAction::IdempotentTerminal => {
                return ok_payload(json!({
                    "ok": true,
                    "taskId": target_tid,
                    "alreadyTerminal": true,
                }));
            }
        }

        let target_proj = target_snap
            .project_id
            .as_deref()
            .map(ha_types::canonical_project_id);
        let queued_dependents: Vec<String> = if cascade {
            let st = ctx.rt.read_scheduler();
            let mut stopped_set = std::collections::HashSet::new();
            stopped_set.insert(target_tid.clone());
            let mut found = Vec::new();
            let mut changed = true;
            while changed {
                changed = false;
                for (tid, snap) in &st.tasks {
                    if stopped_set.contains(tid)
                        || snap.archived
                        || snap.stage == Some(TaskStage::Closed)
                        || !matches!(
                            snap.status,
                            ha_types::TaskStatus::Queued
                                | ha_types::TaskStatus::Created
                                | ha_types::TaskStatus::Blocked
                        )
                    {
                        continue;
                    }
                    let same_proj = snap
                        .project_id
                        .as_deref()
                        .map(ha_types::canonical_project_id)
                        == target_proj;
                    if !same_proj || !is_midflight_manager_for_task(ctx.holder, ctx.snap.policy_subagent_role(), ctx.task_id, snap) {
                        continue;
                    }
                    if snap.depends_on.iter().any(|d| stopped_set.contains(d)) {
                        stopped_set.insert(tid.clone());
                        found.push(tid.clone());
                        changed = true;
                    }
                }
            }
            found
        } else {
            Vec::new()
        };

        ctx.rt
            .stop_task(&target_tid, &reason)
            .await
            .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e.to_string()))?;

        let mut cascaded = Vec::new();
        let cascade_reason = format!("上游任务 `{target_tid}` 已停止：{reason}");
        for dep_tid in queued_dependents {
            if let Some(cur) = ctx.rt.get_task(&dep_tid) {
                if !cur.snapshot.status.is_terminal() && cur.snapshot.stage != Some(TaskStage::Closed) {
                    ctx.rt
                        .stop_task(&dep_tid, &cascade_reason)
                        .await
                        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e.to_string()))?;
                    cascaded.push(dep_tid);
                }
            }
        }

        ok_payload(json!({
            "stopped": true,
            "taskId": target_tid,
            "cascadedTaskIds": cascaded,
        }))
    })
}

