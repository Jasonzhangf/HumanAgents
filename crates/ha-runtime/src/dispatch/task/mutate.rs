use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::task_ops::{task_handoff_op, TaskCreateInput};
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
    let event_id = ctx
        .args
        .trimmed("deliveryEventId")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "deliveryEventId is required".to_string())?;
    let version = ctx
        .args
        .u64("deliveryVersion")
        .ok_or_else(|| "deliveryVersion is required".to_string())?;
    let reason_opt = ctx.args.trimmed("reason").filter(|r| !r.is_empty());
    let projected = ctx
        .rt
        .get_task_full(tid)
        .ok_or_else(|| format!("unknown task: {tid}"))?;
    let snap = projected.snapshot;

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
        let mgr = ctx.rt.resolve_origin_initiator(&s);
        let _ = ctx.rt.send_agent_comm(
            "framework-manager-advisory",
            &mgr,
            &format!("无进展往返提醒（{}）", s.title),
            adv,
        );
    }
    if matches!(stage, TaskStage::Executing | TaskStage::Dispatching) {
        if !ctx.rt.defer_requeue_if_active(tid) {
            let _ = ctx.rt.enqueue(tid);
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
        struct MutateDagCtx {
            tid: String,
            existing_task: Option<crate::ProjectedTask>,
            new_directive_raw: Option<String>,
            aligned_directive: Option<String>,
            steer_plan: Option<(String, String)>,
            output: Option<Value>,
            rejection: Option<String>,
        }
        let mut mctx = MutateDagCtx {
            tid: ctx.args.trimmed_or("taskId", ctx.task_id).to_string(),
            existing_task: None,
            new_directive_raw: ctx.args.trimmed("directive").map(String::from),
            aligned_directive: None,
            steer_plan: None,
            output: None,
            rejection: None,
        };

        ha_operators::fsm::execute_dag_sync(
            &ha_operators::fsm::TASK_MUTATE_DAG,
            &mut mctx,
            |node, mctx| -> Result<Option<ha_operators::fsm::TaskMutateBranch>, String> {
                match node {
                    ha_operators::fsm::TaskMutateNode::LoadAndAuthorizeTarget => {
                        let Some(existing) = ctx.rt.get_task(&mctx.tid) else {
                            mctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                                &format!("unknown task: {}", mctx.tid),
                            ));
                            return Ok(Some(ha_operators::fsm::TaskMutateBranch::Rejected));
                        };
                        mctx.aligned_directive = mctx.new_directive_raw.as_deref().map(|d| {
                            if d.contains("[原始需求锚点 · Origin Anchor") {
                                d.to_string()
                            } else if let Some(anchor) =
                                ctx.rt.resolve_origin_anchor_for_task(&mctx.tid)
                            {
                                format!(
                                    "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
                                )
                            } else {
                                d.to_string()
                            }
                        });
                        mctx.existing_task = Some(existing);
                        Ok(Some(ha_operators::fsm::TaskMutateBranch::Next))
                    }
                    ha_operators::fsm::TaskMutateNode::PlanRunningDeliveryOrPatch => {
                        let existing_task = mctx.existing_task.as_ref().expect("target loaded");
                        let update_mode = ctx
                            .args
                            .alias_trimmed(&["deliveryMode", "delivery_mode"])
                            .map(str::to_ascii_lowercase);
                        let is_currently_running = matches!(
                            existing_task.snapshot.status,
                            ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                        );
                        if is_currently_running && mctx.tid != ctx.task_id {
                            if let Some(dir_text) = mctx.aligned_directive.as_deref() {
                                if update_mode.as_deref() == Some("queue") {
                                    let raw_for_title =
                                        mctx.new_directive_raw.as_deref().unwrap_or(dir_text);
                                    let follow_title = ctx
                                        .args
                                        .trimmed("title")
                                        .map(String::from)
                                        .unwrap_or_else(|| {
                                            let clean_line = raw_for_title
                                                .lines()
                                                .map(str::trim)
                                                .find(|l| {
                                                    !l.is_empty() && !l.starts_with("[原始需求锚点")
                                                })
                                                .unwrap_or(raw_for_title);
                                            format!(
                                                "后续排队：{}",
                                                clean_line.chars().take(48).collect::<String>()
                                            )
                                        });
                                    let existing_queued_followup =
                                        ctx.rt.read_state().tasks.values().find_map(|t| {
                                            (!t.archived
                                                && t.stage != Some(TaskStage::Closed)
                                                && matches!(
                                                    t.status,
                                                    ha_types::TaskStatus::Created
                                                        | ha_types::TaskStatus::Queued
                                                )
                                                && t.parent_task_id
                                                    == existing_task.snapshot.parent_task_id
                                                && t.depends_on.iter().any(|d| d == &mctx.tid)
                                                && t.write_scope
                                                    == existing_task.snapshot.write_scope)
                                                .then(|| t.task_id.clone())
                                        });
                                    if let Some(dup_id) = existing_queued_followup {
                                        let mut um = BTreeMap::new();
                                        um.insert(
                                            "updatedBy".into(),
                                            Value::String(ctx.holder.to_string()),
                                        );
                                        um.insert("title".into(), Value::String(follow_title));
                                        um.insert(
                                            "directive".into(),
                                            Value::String(dir_text.to_string()),
                                        );
                                        if let Err(e) = ctx.rt.store.append(
                                            &ctx.rt.store.journal_path(&dup_id),
                                            "task.updated",
                                            um,
                                        ) {
                                            mctx.rejection = Some(e.to_string());
                                            return Ok(Some(
                                                ha_operators::fsm::TaskMutateBranch::Rejected,
                                            ));
                                        }
                                        if let Some(rebuilt) =
                                            ctx.rt.store.rebuild_task_snapshot(&dup_id)
                                        {
                                            ctx.rt
                                                .write_state()
                                                .tasks
                                                .insert(dup_id.clone(), rebuilt);
                                        }
                                        ctx.rt.broadcast_update(
                                            "task.updated",
                                            json!({ "taskId": dup_id, "dedupedQueuedFollowup": true }),
                                        );
                                        mctx.output = Some(json!({
                                            "updated": true,
                                            "deduped": true,
                                            "deliveryMode": "queue",
                                            "queuedAfterTaskId": mctx.tid,
                                            "taskId": dup_id,
                                            "editableInQueue": true,
                                        }));
                                        return Ok(Some(
                                            ha_operators::fsm::TaskMutateBranch::QueuedFollowupCommitted,
                                        ));
                                    }
                                    match ctx.rt.create_task(
                                        TaskCreateInput {
                                            title: follow_title,
                                            directive: dir_text.to_string(),
                                            project_id: existing_task.snapshot.project_id.clone(),
                                            parent_task_id: existing_task
                                                .snapshot
                                                .parent_task_id
                                                .clone(),
                                            ticket_id: existing_task.snapshot.ticket_id.clone(),
                                            creator_id: Some(ctx.holder.to_string()),
                                            initial_owner: existing_task.snapshot.agent_key.clone(),
                                            agent_key: existing_task.snapshot.agent_key.clone(),
                                            workspace_cwd: existing_task
                                                .snapshot
                                                .workspace_cwd
                                                .clone(),
                                            subagent_role: existing_task.snapshot.subagent_role,
                                            task_kind: existing_task.snapshot.task_kind,
                                            depends_on: vec![mctx.tid.clone()],
                                            write_scope: existing_task.snapshot.write_scope.clone(),
                                            ..Default::default()
                                        },
                                        true,
                                        CreateTrustLevel::Internal,
                                    ) {
                                        Ok(created) => {
                                            mctx.output = Some(json!({
                                                "updated": true,
                                                "deliveryMode": "queue",
                                                "queuedAfterTaskId": mctx.tid,
                                                "taskId": created.snapshot.task_id,
                                                "editableInQueue": true,
                                            }));
                                            return Ok(Some(
                                                ha_operators::fsm::TaskMutateBranch::QueuedFollowupCommitted,
                                            ));
                                        }
                                        Err(e) => {
                                            mctx.rejection = Some(e.to_string());
                                            return Ok(Some(
                                                ha_operators::fsm::TaskMutateBranch::Rejected,
                                            ));
                                        }
                                    }
                                }
                                mctx.steer_plan = Some((mctx.tid.clone(), dir_text.to_string()));
                                return Ok(Some(ha_operators::fsm::TaskMutateBranch::SteerPlanned));
                            }
                        }
                        Ok(Some(ha_operators::fsm::TaskMutateBranch::InPlacePatch))
                    }
                    ha_operators::fsm::TaskMutateNode::ValidateStageAndPersistPatch => {
                        let existing_task = mctx.existing_task.as_ref().expect("target loaded");
                        let edited_in_queue = matches!(
                            existing_task.snapshot.status,
                            ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
                        );
                        let mut upd = BTreeMap::new();
                        if let Some(t) = ctx.args.trimmed("title") {
                            upd.insert("title".into(), Value::String(t.to_string()));
                        }
                        if let Some(n) = ctx.args.str("progressNote") {
                            upd.insert("progressNote".into(), Value::String(n.to_string()));
                        }
                        if let Some(d) = mctx.aligned_directive.as_deref() {
                            upd.insert("directive".into(), Value::String(d.to_string()));
                        }
                        if let Some(s) = ctx.args.trimmed("stage") {
                            let is_manager = ha_operators::fsm::lookup_role_policy_for_key(
                                ctx.holder, None, false,
                            )
                            .can_force_reopen_or_resume;
                            match ha_operators::fsm::evaluate_task_stage_update(
                                &existing_task.snapshot,
                                s,
                            ) {
                                Ok(Some(stage_str)) => {
                                    upd.insert("stage".into(), Value::String(stage_str));
                                }
                                Ok(None) => {}
                                Err(_) if is_manager => {
                                    if existing_task.snapshot.archived {
                                        if let Err(e) = ctx.rt.set_task_archived(&mctx.tid, false) {
                                            mctx.rejection = Some(e.to_string());
                                            return Ok(Some(
                                                ha_operators::fsm::TaskMutateBranch::Rejected,
                                            ));
                                        }
                                    }
                                    if let Err(e) =
                                        ctx.rt.reopen_task_by_actor(&mctx.tid, ctx.holder)
                                    {
                                        mctx.rejection = Some(e.to_string());
                                        return Ok(Some(
                                            ha_operators::fsm::TaskMutateBranch::Rejected,
                                        ));
                                    }
                                    upd.insert(
                                        "stage".into(),
                                        Value::String(s.to_ascii_lowercase()),
                                    );
                                }
                                Err(msg) => {
                                    mctx.rejection = Some(msg);
                                    return Ok(Some(ha_operators::fsm::TaskMutateBranch::Rejected));
                                }
                            }
                        }
                        if let Err(e) = ctx.rt.persist_task_update(&mctx.tid, upd) {
                            mctx.rejection = Some(e.to_string());
                            return Ok(Some(ha_operators::fsm::TaskMutateBranch::Rejected));
                        }
                        ctx.rt
                            .broadcast_update("task.updated", json!({ "taskId": mctx.tid }));
                        mctx.output = Some(json!({
                            "updated": true,
                            "editedInQueue": edited_in_queue,
                            "taskId": mctx.tid,
                        }));
                        Ok(Some(ha_operators::fsm::TaskMutateBranch::Next))
                    }
                    ha_operators::fsm::TaskMutateNode::FinalizeTaskMutate => Ok(None),
                }
            },
        )?;

        if let Some(err) = mctx.rejection {
            return Err(err);
        }
        if let Some((target_tid, dir_text)) = mctx.steer_plan {
            let steered = ctx
                .rt
                .steer_task(&target_tid, &dir_text, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            return ok_json(json!({
                "updated": true,
                "steered": true,
                "deliveryMode": "steer",
                "taskId": target_tid,
                "task": steered,
            }));
        }
        ok_json(mctx.output.unwrap_or_else(|| json!({ "updated": true })))
    })
}

pub(super) fn op_plan_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    if ctx.rt.get_task(target_tid).is_none() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {target_tid}"),
        ));
    }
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

#[cfg(test)]
mod tests {
    use crate::KernelRuntime;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{TaskSnapshot, TaskStage, TaskStatus, ToolCall};
    use serde_json::{json, Value};
    use std::{collections::BTreeMap, sync::Arc};

    fn isolated_runtime() -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("ha-resume-tool-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, false), dir)
    }

    fn install_task(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        status: TaskStatus,
        stage: Option<TaskStage>,
    ) -> TaskSnapshot {
        let mut cm = BTreeMap::new();
        cm.insert("title".into(), json!(format!("Title {task_id}")));
        cm.insert("directive".into(), json!("original directive"));
        cm.insert("projectId".into(), json!("p-resume-tool"));
        let _ = rt
            .store
            .append(&rt.store.journal_path(task_id), "task.created", cm);
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": task_id,
            "title": format!("Title {task_id}"),
            "directive": "original directive",
            "projectId": "p-resume-tool",
            "status": status,
            "ownerEpoch": 0,
            "createdAt": chrono::Utc::now().to_rfc3339(),
            "updatedAt": chrono::Utc::now().to_rfc3339(),
        }))
        .expect("deserialize base task snapshot");
        snap.status = status;
        snap.stage = stage;
        rt.write_state()
            .tasks
            .insert(task_id.to_string(), snap.clone());
        snap
    }

    fn journal_kind_count(rt: &Arc<KernelRuntime>, task_id: &str, kind: &str) -> usize {
        rt.read_task_journal_tail(task_id, 500)
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }

    fn queued_or_active(rt: &Arc<KernelRuntime>, task_id: &str) -> bool {
        let st = rt.read_state();
        st.active.contains(task_id) || st.queue.iter().any(|q| q == task_id)
    }

    async fn call_task_resume(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        directive: Option<&str>,
    ) -> ha_types::ToolResult {
        let snap = rt.get_task(task_id).unwrap().snapshot;
        let mut arguments: BTreeMap<String, Value> = BTreeMap::new();
        arguments.insert("taskId".into(), json!(task_id));
        if let Some(d) = directive {
            arguments.insert("directive".into(), json!(d));
        }
        let call = ToolCall {
            call_id: "c-resume".into(),
            name: "task.resume".into(),
            arguments,
        };
        rt.handle_kernel_tool(task_id, &snap, "p-resume-tool:implicit", &call, &[])
            .await
            .expect("task.resume handled")
    }

    async fn call_task_update_stage(
        rt: &Arc<KernelRuntime>,
        task_id: &str,
        stage: &str,
    ) -> ha_types::ToolResult {
        let snap = rt.get_task(task_id).unwrap().snapshot;
        let mut arguments: BTreeMap<String, Value> = BTreeMap::new();
        arguments.insert("taskId".into(), json!(task_id));
        arguments.insert("stage".into(), json!(stage));
        let call = ToolCall {
            call_id: "c-update-stage".into(),
            name: "task.update".into(),
            arguments,
        };
        rt.handle_kernel_tool(task_id, &snap, "p-resume-tool:implicit", &call, &[])
            .await
            .expect("task.update handled")
    }

    #[tokio::test]
    async fn task_resume_tool_rejects_closed_stage_without_side_effects() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "tool-closed-stage",
            TaskStatus::Running,
            Some(TaskStage::Closed),
        );
        let res = call_task_resume(&rt, "tool-closed-stage", Some("new directive")).await;
        assert!(!res.ok, "closed-stage resume must fail: {}", res.output);
        assert!(res.output.contains("已关闭任务不可 resume"));
        assert_eq!(
            journal_kind_count(&rt, "tool-closed-stage", "task.resumed"),
            0
        );
        assert_eq!(
            journal_kind_count(&rt, "tool-closed-stage", "task.updated"),
            0
        );
        assert!(!queued_or_active(&rt, "tool-closed-stage"));
        assert_eq!(
            rt.get_task("tool-closed-stage").unwrap().snapshot.directive,
            "original directive"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_update_tool_rejects_reviving_closed_task_without_journal_write() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "update-closed-stage",
            TaskStatus::Running,
            Some(TaskStage::Closed),
        );
        let res = call_task_update_stage(&rt, "update-closed-stage", "executing").await;
        assert!(!res.ok);
        assert_eq!(
            journal_kind_count(&rt, "update-closed-stage", "task.updated"),
            0
        );
        assert_eq!(
            rt.get_task("update-closed-stage").unwrap().snapshot.stage,
            Some(TaskStage::Closed)
        );
        assert!(!queued_or_active(&rt, "update-closed-stage"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_update_tool_rejects_reviving_terminal_status() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "update-succeeded",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );
        let res = call_task_update_stage(&rt, "update-succeeded", "dispatching").await;
        assert!(!res.ok);
        assert_eq!(
            journal_kind_count(&rt, "update-succeeded", "task.updated"),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_update_tool_allows_stage_change_on_live_task() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "update-live",
            TaskStatus::Queued,
            Some(TaskStage::Dispatching),
        );
        rt.write_state().queue.push_back("update-live".to_string());
        let res = call_task_update_stage(&rt, "update-live", "executing").await;
        assert!(res.ok, "{}", res.output);
        assert_eq!(journal_kind_count(&rt, "update-live", "task.updated"), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_resume_tool_rejects_terminal_status_without_side_effects() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "tool-succeeded",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );
        let res = call_task_resume(&rt, "tool-succeeded", None).await;
        assert!(!res.ok);
        assert!(res.output.contains("已关闭任务不可 resume"));
        assert_eq!(journal_kind_count(&rt, "tool-succeeded", "task.resumed"), 0);
        assert!(!queued_or_active(&rt, "tool-succeeded"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_resume_tool_allows_live_state_and_records_task_resumed() {
        let (rt, dir) = isolated_runtime();
        install_task(
            &rt,
            "tool-live-queued",
            TaskStatus::Queued,
            Some(TaskStage::Dispatching),
        );
        let res = call_task_resume(&rt, "tool-live-queued", None).await;
        assert!(res.ok, "{}", res.output);
        assert!(res.output.contains("\"resumed\":true"));
        assert_eq!(
            journal_kind_count(&rt, "tool-live-queued", "task.resumed"),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_mutate_ops_reject_unknown_task_without_creating_phantom_journal() {
        let (rt, dir) = isolated_runtime();
        let caller = install_task(
            &rt,
            "caller-task",
            TaskStatus::Running,
            Some(TaskStage::Executing),
        );
        let missing_id = "task-nonexistent-9edc1a2";

        let call = |name: &str, arguments: BTreeMap<String, Value>| ToolCall {
            call_id: format!("c-{name}"),
            name: name.into(),
            arguments,
        };

        let mut upd_args = BTreeMap::new();
        upd_args.insert("taskId".into(), Value::String(missing_id.into()));
        upd_args.insert("progressNote".into(), Value::String("phantom note".into()));
        let upd_res = rt
            .handle_kernel_tool(
                &caller.task_id,
                &caller,
                "proj-1:explicit",
                &call("task.update", upd_args),
                &[],
            )
            .await
            .unwrap();
        assert!(!upd_res.ok, "task.update on unknown task must fail");

        let mut plan_args = BTreeMap::new();
        plan_args.insert("taskId".into(), Value::String(missing_id.into()));
        plan_args.insert("focus".into(), Value::String("phantom focus".into()));
        plan_args.insert(
            "steps".into(),
            json!([{ "id": "s1", "title": "step 1", "status": "pending" }]),
        );
        let plan_res = rt
            .handle_kernel_tool(
                &caller.task_id,
                &caller,
                "proj-1:explicit",
                &call("plan.update", plan_args),
                &[],
            )
            .await
            .unwrap();
        assert!(!plan_res.ok, "plan.update on unknown task must fail");

        let mut handoff_args = BTreeMap::new();
        handoff_args.insert("taskId".into(), Value::String(missing_id.into()));
        handoff_args.insert("toOwner".into(), Value::String("proj-1:explicit".into()));
        let handoff_res = rt
            .handle_kernel_tool(
                &caller.task_id,
                &caller,
                "proj-1:implicit",
                &call("task.handoff", handoff_args),
                &[],
            )
            .await
            .unwrap();
        assert!(!handoff_res.ok, "task.handoff on unknown task must fail");

        assert!(
            !rt.store.journal_path(missing_id).exists(),
            "missing task journal must NEVER be created by task.update / plan.update / task.handoff"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
