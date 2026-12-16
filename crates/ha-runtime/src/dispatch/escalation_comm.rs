use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{TaskStage, DEFAULT_CEO_AGENT_KEY};
use serde_json::json;

pub(super) fn op_qqbot_send(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        ctx.rt
            .qqbot_send(
                ctx.args.str("text"),
                ctx.args.str("imagePath"),
                ctx.args.str("filePath"),
                ctx.args.str("fileName"),
            )
            .await
            .map(|v| v.to_string())
            .map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!("qqbot.send 失败：{e}"),
                )
            })
    })
}

pub(super) fn op_permission_request(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let reason = ctx
        .args
        .trimmed("reason")
        .ok_or("permission.request 缺少必填参数 reason：框架不自动填充默认审批理由。")?;
    let t = ctx
        .rt
        .escalate_task_blocked(
            ctx.task_id,
            ha_types::ApprovalKind::Permission,
            reason,
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "escalated": true, "task": t }))
}

pub(super) fn op_approval_decision(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let target_tid = ctx.args.str_or("taskId", ctx.task_id);
        let note = ctx.args.str("note");
        let decision = match ctx.call.name.as_str() {
            "approval.approve" => "approve",
            "approval.reject" => "reject",
            _ => "escalate",
        };
        match ctx
            .rt
            .resolve_task_approval_decision(
                target_tid,
                decision,
                ctx.holder,
                note,
                ha_types::ApprovalChannel::Agent,
            )
            .await
        {
            Ok(resolution) => {
                let outcome = resolution.outcome;
                let mut receipt = json!({
                    "ok": true,
                    "decision": outcome.decision_label(),
                    "requestedDecision": decision,
                    "approver": resolution
                        .task
                        .snapshot
                        .pending_approval
                        .as_ref()
                        .map(|a| a.current_approver.clone())
                        .unwrap_or_else(|| ctx.holder.to_string()),
                    "task": resolution.task,
                });
                match outcome.refused_capability() {
                    Some(cap) => {
                        receipt["capability"] = json!(cap);
                        receipt["reason"] = json!(cap.agent_approval_limitation());
                        receipt["refusedBy"] = json!("approver_lacks_capability");
                        receipt["nowPendingOn"] =
                            json!(receipt["approver"].as_str().unwrap_or("human"));
                        receipt["executorDirective"] = json!("handed_over");
                    }
                    None => {
                        if let Some(n) = note {
                            receipt["note"] = json!(n);
                        }
                    }
                }
                ok_json(receipt)
            }
            Err(e) => Err(json!({
                "ok": false,
                "decision": decision,
                "applied": false,
                "error": e.to_string(),
            })
            .to_string()),
        }
    })
}

pub(super) fn op_comm_inbox(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let msgs = ctx
        .rt
        .read_agent_inbox_unread(ctx.holder, ctx.args.bool_or("includeRead", false));
    ok_json(json!({ "agentKey": ctx.holder, "count": msgs.len(), "messages": msgs }))
}

pub(super) fn op_swarm_send(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        if let Some(target_tid) = ctx.args.trimmed("taskId") {
            use ha_operators::fsm::object_coupling_table::SWARM_DIRECTED_INPUT;
            let msg = ctx
                .args
                .alias_trimmed(&["message", "directive", "body"])
                .ok_or_else(|| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "swarm.send 指定 taskId 时必须提供非空 message（或 directive/body）内容。",
                    )
                })?;
            let existing = ctx.rt.get_task(target_tid).ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                    &format!("unknown task: {target_tid}"),
                )
            })?;
            let delivery_mode = ctx
                .args
                .trimmed("deliveryMode")
                .map(str::to_ascii_lowercase);
            let can_wake = ctx.args.bool_or("wake", true);
            let action = ha_operators::fsm::evaluate_swarm_send_task_admission(
                ctx.holder,
                ctx.task_id,
                &existing.snapshot,
                delivery_mode.as_deref(),
                !msg.trim().is_empty(),
                can_wake,
            )?;
            let explicit_delivery_id = ctx
                .args
                .alias_trimmed(&["deliveryEventId", "deliveryId", "eventId", "correlationId"])
                .filter(|s| !s.is_empty());
            let ev_id = ha_operators::fsm::resolve_collab_delivery_event_id(
                explicit_delivery_id,
                SWARM_DIRECTED_INPUT,
                None,
            );
            if let Some(ref eid) = ev_id {
                if existing
                    .snapshot
                    .consumed_delivery_ids
                    .iter()
                    .any(|x| x == eid)
                {
                    use ha_operators::fsm::dispatch_policy_op::{
                        resolve_swarm_redelivery, SwarmRedelivery,
                    };
                    let events = ctx.rt.store.replay(&ctx.rt.store.journal_path(target_tid));
                    match resolve_swarm_redelivery(&events, eid, existing.snapshot.status)? {
                        SwarmRedelivery::Received => {}
                        SwarmRedelivery::FinishSteer {
                            directive,
                            handed_off,
                        } => {
                            ctx.rt
                                .finish_steer(target_tid, directive, handed_off)
                                .map_err(|e| e.to_string())?;
                        }
                        SwarmRedelivery::EnsureQueued => {
                            ctx.rt
                                .ensure_delivery_queued(target_tid)
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    return ok_json(json!({
                        "sent": true,
                        "deduplicated": true,
                        "deliveryEventId": explicit_delivery_id,
                        "taskId": target_tid,
                    }));
                }
            }
            match action {
                ha_operators::fsm::SwarmSendTaskAction::SteerRunning
                    if target_tid != ctx.task_id =>
                {
                    let steered = ctx
                        .rt
                        .steer_task_with_delivery_id_from_source(
                            target_tid,
                            msg,
                            Vec::new(),
                            ev_id.as_deref(),
                            SWARM_DIRECTED_INPUT,
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    return ok_json(json!({
                        "sent": true,
                        "steered": true,
                        "deliveryMode": "steer",
                        "taskId": target_tid,
                        "task": steered,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::QueueBehindActiveTurn
                | ha_operators::fsm::SwarmSendTaskAction::SteerRunning => {
                    ctx.rt
                        .record_task_input_with_event_id(
                            target_tid,
                            msg,
                            SWARM_DIRECTED_INPUT,
                            None,
                            &[],
                            false,
                            ev_id.as_deref(),
                        )
                        .map_err(|e| e.to_string())?;
                    let deferred = ctx.rt.defer_requeue_if_active(target_tid);
                    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                        ctx.rt
                            .write_state()
                            .tasks
                            .insert(target_tid.to_string(), rebuilt);
                    }
                    if !deferred {
                        ctx.rt
                            .ensure_delivery_queued(target_tid)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_json(json!({
                        "sent": true,
                        "queued": true,
                        "deliveryMode": "queue",
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::AppendAndEnsureQueued => {
                    ctx.rt
                        .record_task_input_with_event_id(
                            target_tid,
                            msg,
                            SWARM_DIRECTED_INPUT,
                            None,
                            &[],
                            false,
                            ev_id.as_deref(),
                        )
                        .map_err(|e| e.to_string())?;
                    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                        ctx.rt
                            .write_state()
                            .tasks
                            .insert(target_tid.to_string(), rebuilt);
                    }
                    if existing.snapshot.status == ha_types::TaskStatus::Created {
                        ctx.rt
                            .ensure_delivery_queued(target_tid)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_json(json!({
                        "sent": true,
                        "queued": true,
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::ReopenIdleYielded
                | ha_operators::fsm::SwarmSendTaskAction::ReopenTerminalByManager => {
                    if existing.snapshot.archived {
                        ctx.rt
                            .set_task_archived(target_tid, false)
                            .map_err(|e| e.to_string())?;
                    }
                    let appended = ctx
                        .rt
                        .record_task_input_with_event_id(
                            target_tid,
                            msg,
                            SWARM_DIRECTED_INPUT,
                            None,
                            &[],
                            false,
                            ev_id.as_deref(),
                        )
                        .map_err(|e| e.to_string())?;
                    if appended.is_some() {
                        ctx.rt
                            .reopen_task_by_actor(target_tid, ctx.holder)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_json(json!({
                        "sent": true,
                        "resumed": appended.is_some(),
                        "deduplicated": appended.is_none(),
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::ResumeLive => {
                    let appended = ctx
                        .rt
                        .record_task_input_with_event_id(
                            target_tid,
                            msg,
                            SWARM_DIRECTED_INPUT,
                            None,
                            &[],
                            false,
                            ev_id.as_deref(),
                        )
                        .map_err(|e| e.to_string())?;
                    if appended.is_some() {
                        ctx.rt
                            .resume_task_by_actor(target_tid, ctx.holder)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_json(json!({
                        "sent": true,
                        "resumed": appended.is_some(),
                        "deduplicated": appended.is_none(),
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::RecordInputOnly => {
                    ctx.rt
                        .record_task_input_with_event_id(
                            target_tid,
                            msg,
                            SWARM_DIRECTED_INPUT,
                            None,
                            &[],
                            false,
                            ev_id.as_deref(),
                        )
                        .map_err(|e| e.to_string())?;
                    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                        ctx.rt
                            .write_state()
                            .tasks
                            .insert(target_tid.to_string(), rebuilt);
                    }
                    return ok_json(json!({
                        "sent": true,
                        "resumed": false,
                        "taskId": target_tid,
                    }));
                }
            }
        }
        op_comm_send(ctx).await
    })
}

pub(super) fn op_comm_send(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let to = ctx
            .args
            .alias_str(&["toAgentKey", "toAddress", "to"])
            .unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let msg_body = ctx
            .args
            .alias_str(&["body", "message", "directive"])
            .unwrap_or("");
        if let Some((remote_dev_id, remote_nick, resolved_target_key)) =
            ctx.rt.resolve_machine_workspace_address(to)
        {
            let payload = json!({
                "fromAgentKey": ctx.holder,
                "toAgentKey": resolved_target_key,
                "subject": ctx.args.str_or("subject", "跨机器消息"),
                "body": msg_body,
            });
            let res = ctx
                .rt
                .send_remote_envelope(&remote_dev_id, "comm.send", payload, "durable_queue")
                .await
                .map_err(|e| format!("跨机器消息投递到 {remote_dev_id} 失败：{e}"))?;
            return ok_json(json!({
                "sent": res.ok,
                "remote": true,
                "targetMachineId": remote_dev_id,
                "targetMachineName": remote_nick,
                "resolvedTargetKey": resolved_target_key,
                "delivery": res,
            }));
        }
        let caller_proj = ha_types::project_id_from_agent_key(ctx.holder);
        let target_proj_str = ha_types::project_id_from_agent_key(to);
        let is_cross_proj = !target_proj_str.is_empty() && target_proj_str != caller_proj;
        let auto_fix = ctx.args.bool_or("autoFix", false);
        let wake = ctx.args.bool_or("wake", ctx.call.name == "swarm.send");
        let target_role = ha_types::ConsoleAgentRole::from_agent_key(to);
        let route_rule =
            ha_operators::fsm::evaluate_comm_send_route(is_cross_proj, target_role, auto_fix);
        if is_cross_proj && !ctx.rt.project_exists(target_proj_str) {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("目标项目不存在：{target_proj_str}，拒绝发送跨项目消息"),
            ));
        }
        if route_rule.disposition
            == ha_operators::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit
        {
            let explicit_key = ha_types::agent_key_for_project(
                target_proj_str,
                ha_types::ConsoleAgentRole::Explicit,
            );
            return Err(ha_operators::fsm::format_agent_error(
                route_rule
                    .error_code
                    .unwrap_or(ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied),
                &format!(
                    "跨项目封装红线：外部禁止直接向其他项目的隐式 Agent（{to}）发消息，请发送给目标项目的显式 Agent（{explicit_key}）。"
                ),
            ));
        }
        if let Some((remote_dev_id, remote_dev_name)) =
            ctx.rt.remote_machine_for_project(target_proj_str)
        {
            let payload = json!({
                "toAgentKey": to,
                "fromAgentKey": ctx.holder,
                "subject": ctx.args.str_or("subject", "跨机器协作消息"),
                "body": msg_body,
            });
            let res = ctx
                .rt
                .send_remote_envelope(&remote_dev_id, "comm.send", payload, "durable_queue")
                .await
                .map_err(|e| format!("跨机器消息投递到 {remote_dev_id} 失败：{e}"))?;
            return ok_json(json!({
                "sent": res.ok,
                "remote": true,
                "targetMachineId": remote_dev_id,
                "targetMachineName": remote_dev_name,
                "delivery": res,
            }));
        }
        let subject = ctx.args.str_or("subject", "Agent 通知");
        let body = msg_body;
        ctx.rt
            .send_agent_comm(ctx.holder, to, subject, body)
            .map_err(|e| e.to_string())?;
        let mut dispatched_task_id = None;
        if auto_fix || wake {
            let target_proj = if !target_proj_str.is_empty() {
                Some(target_proj_str.to_string())
            } else {
                ctx.snap.project_id.clone()
            };
            let target_cwd = target_proj
                .as_deref()
                .and_then(|pid| ctx.rt.find_project_cwd(pid));
            let eff_owner = match route_rule.disposition {
                ha_operators::fsm::CommSendTargetDisposition::RouteToTargetExplicit => {
                    ha_types::agent_key_for_project(
                        target_proj_str,
                        ha_types::ConsoleAgentRole::Explicit,
                    )
                }
                ha_operators::fsm::CommSendTargetDisposition::RouteToTargetImplicit => {
                    ha_types::sibling_agent_key(to, ha_types::ConsoleAgentRole::Implicit)
                }
                ha_operators::fsm::CommSendTargetDisposition::DeliverDirect => to.to_string(),
                ha_operators::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit => {
                    unreachable!("denied before delivery")
                }
            };
            let title = if auto_fix {
                format!("自动修复：{subject}")
            } else {
                format!("收到消息唤醒：{subject}")
            };
            let directive = if auto_fix {
                format!(
                    "收到来自 {} 的自动修复请求，请核查并按 Bug -> Ticket -> Task 表单流程处理：\n{body}",
                    ctx.holder
                )
            } else {
                // A wake is stored in task.created or task.input. Only an explicit
                // mailbox read should put the sender's message into model history.
                "收到新的协作消息。请用 comm.inbox 查看正文，用 inbox.list 查看待办。".to_owned()
            };
            let explicit_delivery_id = ctx
                .args
                .alias_trimmed(&["deliveryEventId", "deliveryId", "eventId", "correlationId"])
                .filter(|s| !s.is_empty());
            let resolved_delivery_id = ha_operators::fsm::resolve_collab_delivery_event_id(
                explicit_delivery_id,
                "comm_send",
                None,
            );
            let dedupe_key = resolved_delivery_id
                .clone()
                .unwrap_or_else(|| format!("comm:{}:{eff_owner}:{subject}", ctx.holder));
            ctx.rt
                .enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: eff_owner.clone(),
                    project_id: target_proj.clone(),
                    category: ha_types::InboxCategory::Task,
                    priority: if auto_fix {
                        ha_types::InboxPriority::P1
                    } else {
                        ha_types::InboxPriority::P2
                    },
                    title: if auto_fix { title.clone() } else { subject.to_owned() },
                    summary: (if auto_fix { directive.as_str() } else { body }).chars().take(280).collect(),
                    source: ctx.holder.to_string(),
                    dedupe_key: Some(dedupe_key),
                    ref_task_id: Some(ctx.task_id.to_string()),
                    ref_ticket_id: ctx.snap.ticket_id.clone(),
                })
                .map_err(|e| format!("消息写入目标优先级任务栏失败：{e}"))?;
            let target_paused = ctx.rt.is_restarting_freeze()
                || ctx.rt.is_agent_paused(&eff_owner)
                || target_proj
                    .as_deref()
                    .is_some_and(|pid| ctx.rt.is_project_paused(pid));
            if !target_paused {
                // Single-Runtime Explicit/CEO Coalescing driven by COMM_SEND_ROUTE_TABLE:
                // Match ALL live/open control-plane statuses (including Waiting/Blocked on ask.user)
                // so repeated `comm.send(wake/autoFix)` NEVER spawns duplicate runtimes.
                let existing_single_rt = if route_rule.coalesce_single_runtime {
                    ctx.rt
                        .read_state()
                        .tasks
                        .values()
                        .find(|t| {
                            !t.archived
                                && t.stage != Some(TaskStage::Closed)
                                && matches!(
                                    t.status,
                                    ha_types::TaskStatus::Running
                                        | ha_types::TaskStatus::Queued
                                        | ha_types::TaskStatus::Created
                                        | ha_types::TaskStatus::Waiting
                                        | ha_types::TaskStatus::Blocked
                                        | ha_types::TaskStatus::ReadyForReview
                                )
                                && (t.current_owner.as_deref() == Some(eff_owner.as_str())
                                    || t.agent_key.as_deref() == Some(eff_owner.as_str()))
                        })
                        .map(|t| (t.task_id.clone(), t.status, t.pending_approval.is_some()))
                } else {
                    None
                };
                if let Some((existing_tid, existing_status, has_pending_approval)) =
                    existing_single_rt
                {
                    let already_consumed = resolved_delivery_id.as_deref().is_some_and(|eid| {
                        ctx.rt
                            .read_state()
                            .tasks
                            .get(&existing_tid)
                            .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == eid))
                    });
                    let approval_pending = existing_status == ha_types::TaskStatus::Blocked
                        || (existing_status == ha_types::TaskStatus::Waiting
                            && has_pending_approval);
                    if !already_consumed && !approval_pending {
                        ctx.rt
                            .record_task_input_with_event_id(
                                &existing_tid,
                                &directive,
                                "comm_send",
                                None,
                                &[],
                                false,
                                resolved_delivery_id.as_deref(),
                            )
                            .map_err(|e| format!("消息写入目标会话失败：{e}"))?;
                        if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(&existing_tid) {
                            ctx.rt
                                .write_state()
                                .tasks
                                .insert(existing_tid.clone(), rebuilt);
                        }
                        if matches!(
                            existing_status,
                            ha_types::TaskStatus::Created | ha_types::TaskStatus::ReadyForReview
                        ) {
                            ctx.rt
                                .enqueue(&existing_tid)
                                .map_err(|e| format!("唤醒目标会话入队失败：{e}"))?;
                        }
                    }
                    dispatched_task_id = Some(existing_tid);
                } else {
                    let sender_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
                    let policy = ha_operators::fsm::evaluate_comm_send_parent_policy(sender_role);
                    let parent_tid = policy
                        .attach_sender_as_parent
                        .then(|| ctx.task_id.to_string());
                    let eff_creator = match policy.creator_mode {
                        ha_operators::fsm::CommSendCreatorMode::Sender => ctx.holder.to_string(),
                        ha_operators::fsm::CommSendCreatorMode::TargetProjectExplicit => {
                            target_proj
                                .as_deref()
                                .map(|pid| {
                                    ha_types::agent_key_for_project(
                                        pid,
                                        ha_types::ConsoleAgentRole::Explicit,
                                    )
                                })
                                .unwrap_or_else(|| ctx.holder.to_string())
                        }
                    };
                    let t = ctx
                        .rt
                        .create_task(
                            TaskCreateInput {
                                title,
                                directive,
                                project_id: target_proj,
                                parent_task_id: parent_tid,
                                creator_id: Some(eff_creator),
                                initial_owner: Some(eff_owner.clone()),
                                agent_key: Some(eff_owner),
                                workspace_cwd: target_cwd,
                                delivery_event_id: explicit_delivery_id.map(ToString::to_string),
                                ..Default::default()
                            },
                            true,
                            CreateTrustLevel::Internal,
                        )
                        .map_err(|e| format!("消息已投递，但唤醒/派发失败：{e}"))?;
                    dispatched_task_id = Some(t.snapshot.task_id);
                }
            }
        }
        ok_json(json!({
            "sent": true,
            "to": to,
            "wokenTaskId": dispatched_task_id,
            "autoFixTaskId": dispatched_task_id,
        }))
    })
}

pub(super) fn op_user_reply(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if !ha_operators::fsm::lookup_role_policy_for_key(
        ctx.holder,
        ctx.snap.subagent_role,
        ctx.snap.is_design_member(),
    )
    .can_emit_user_chat
    {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
            "user.reply 仅允许显式 Agent 或全局 CEO 在面向用户的会话中调用。",
        ));
    }
    let message = ctx.args.trimmed("message").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            "user.reply 的 message 不能为空。",
        )
    })?;
    let kind = ctx.args.str_or("kind", "progress");
    let focus = ctx.args.trimmed("focus");
    if let Some(f) = focus {
        ctx.rt.set_task_live_focus(ctx.task_id, f);
    }
    ctx.rt.append_chat(
        "assistant",
        message,
        Some(ctx.holder),
        Some(ctx.task_id),
        &[],
    );
    ok_json(json!({
        "replied": true,
        "kind": kind,
        "focus": focus,
        "agentKey": ctx.holder,
    }))
}

pub(super) fn op_ask_user(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
    let options = ctx.args.option_labels("options");
    if !ctx.rt.is_active_ceo_node() {
        let q = ctx
            .args
            .trimmed("question")
            .ok_or("ask.user 缺少必填参数 question：框架禁止自动补全默认审批问题文案。")?;
        ctx.rt
            .escalate_task_agent_ask(ctx.task_id, q, &options, ctx.holder)
            .map_err(|e| e.to_string())?;
        ctx.rt.forward_remote_ask_to_active_ceo(
            ctx.task_id,
            &ctx.snap.title,
            ctx.holder,
            q,
            &options,
        );
        return ok_json(json!({
            "waiting": true,
            "routedVia": "ask.agent",
            "targetAgent": DEFAULT_CEO_AGENT_KEY,
            "question": q,
            "options": options,
        }));
    }
    ha_operators::fsm::evaluate_task_transition(
        ctx.snap,
        ha_operators::fsm::TaskOp::AskUser,
        &ha_operators::fsm::TaskOpContext {
            caller_role: Some(caller_role),
            ..Default::default()
        },
    )?;
    let formatted_q =
        ha_operators::escalation_op::validate_and_format_human_approval_brief(ctx.args.0)?;
    let multi_select = ctx
        .args
        .alias_bool_or(&["multiSelect", "isMultiSelect", "multi_select"], false);
    ctx.rt
        .escalate_task_blocked_with_options_ex(
            ctx.task_id,
            ha_types::ApprovalKind::Feedback,
            &formatted_q,
            &options,
            ctx.holder,
            multi_select,
            None,
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({
        "waiting": true,
        "question": formatted_q,
        "options": options,
        "multiSelect": multi_select,
    }))
}

pub(super) fn op_ask_agent(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false);
    let is_remote_node = !ctx.rt.is_active_ceo_node();
    let is_from_remote_or_agent = ctx
        .snap
        .creator_id
        .as_deref()
        .map(|c| !c.is_empty() && c != "user")
        .unwrap_or(false);
    if caller_policy.can_manage_global_workspace && !is_remote_node && !is_from_remote_or_agent {
        return Err(
            "全局 CEO 处理人类直接会话时没有上游 Agent；请按紧急程度自行裁决并向用户汇报，确属紧急/不可抗力/高危决策才使用 ask.user。"
                .to_string(),
        );
    }
    let q = ctx
        .args
        .trimmed("question")
        .ok_or("ask.agent 缺少必填参数 question：框架不自动填充默认提问内容。")?;
    let options = ctx.args.option_labels("options");
    let issuer = ctx
        .rt
        .resolve_ticket_issuer(ctx.snap)
        .map_err(|e| e.to_string())?;
    let projected = ctx
        .rt
        .escalate_task_agent_ask(ctx.task_id, q, &options, ctx.holder)
        .map_err(|e| e.to_string())?;
    if is_remote_node && caller_policy.is_control_plane_slot {
        ctx.rt.forward_remote_ask_to_active_ceo(
            ctx.task_id,
            &ctx.snap.title,
            ctx.holder,
            q,
            &options,
        );
    }
    ctx.rt
        .send_agent_comm(
            ctx.holder,
            &issuer,
            &format!("待上游决策 / 审批（{}）", ctx.snap.title),
            q,
        )
        .map_err(|e| e.to_string())?;
    let relay_target = projected
        .snapshot
        .pending_approval
        .as_ref()
        .map(|a| a.origin_initiator.clone())
        .unwrap_or_else(|| issuer.clone());
    ok_json(json!({
        "waiting": true,
        "targetAgent": issuer,
        "relayExplicitAgent": relay_target,
        "question": q,
        "options": options,
    }))
}

#[cfg(test)]
mod tests {
    use crate::{CreateTrustLevel, KernelRuntime};
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::ToolCall;
    use serde_json::json;

    #[tokio::test]
    async fn approve_receipt_reports_refusal_for_human_only_capability() {
        let dir = std::env::temp_dir().join(format!(
            "ha-approve-receipt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "bulk-approve".into(),
                    directive: "clean build dir".into(),
                    project_id: Some("p1".into()),
                    creator_id: Some("p1:explicit".into()),
                    agent_key: Some("p1:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        rt.escalate_task_blocked_with_capability(
            &tid,
            ha_types::ApprovalKind::Permission,
            "工具 exec_command 权限受阻：sandbox: bulk delete requires prior permission approval: rm -rf /tmp/x",
            &[],
            "p1:implicit",
            Some(ha_types::BlockedCapability::BulkDelete),
        )
        .unwrap();
        let snap = rt.get_task(&tid).unwrap().snapshot;

        let call = ToolCall {
            call_id: "c-approve".into(),
            name: "approval.approve".into(),
            arguments: [("taskId".to_string(), json!(tid))].into_iter().collect(),
        };
        let res = rt
            .handle_kernel_tool(&tid, &snap, "p1:explicit", &call, &[])
            .await
            .expect("approval.approve is a kernel tool");
        assert!(res.ok, "the API call itself was accepted: {}", res.output);

        let receipt: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        let decision = receipt["decision"].as_str().unwrap();
        assert_eq!(decision, "approve_refused_capability", "{}", res.output);
        assert_eq!(
            receipt["approver"].as_str(),
            Some("human"),
            "{}",
            res.output
        );
        assert_eq!(
            receipt["capability"].as_str(),
            Some("bulk_delete"),
            "{}",
            res.output
        );
        assert_eq!(
            receipt["requestedDecision"].as_str(),
            Some("approve"),
            "{}",
            res.output
        );
        assert!(receipt["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("不会授予删除能力"));

        let journal = rt.store.replay(&rt.store.journal_path(&tid));
        let last_blocked = journal
            .iter()
            .rev()
            .find(|e| e.kind == "task.blocked")
            .unwrap();
        assert_eq!(
            last_blocked.data["approval"]["currentApprover"].as_str(),
            Some("human")
        );
        assert!(!journal.iter().any(|e| e.kind == "task.approval_resolved"));
        assert_eq!(
            rt.get_task(&tid).unwrap().snapshot.status,
            ha_types::TaskStatus::Blocked
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_auto_fix_detaches_parent_task_so_child_never_orphans() {
        let dir =
            std::env::temp_dir().join(format!("ha-mem-autofix-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let mem_task = rt
            .create_task(
                TaskCreateInput {
                    title: "[记忆审计:t0]".into(),
                    directive: "审计".into(),
                    project_id: Some("p1".into()),
                    agent_key: Some("p1:memory".into()),
                    initial_owner: Some("p1:memory".into()),
                    task_category: Some(ha_types::TaskCategory::MemoryAudit),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let mem_tid = mem_task.snapshot.task_id.clone();

        let mut args = std::collections::BTreeMap::new();
        args.insert("to".into(), json!("p1:explicit"));
        args.insert("subject".into(), json!("巡检异常修复"));
        args.insert("body".into(), json!("发现脚本漂移"));
        args.insert("autoFix".into(), json!(true));
        let call = ToolCall {
            call_id: "c-mem-autofix".into(),
            name: "comm.send".into(),
            arguments: args,
        };
        let res = rt
            .handle_kernel_tool(&mem_tid, &mem_task.snapshot, "p1:memory", &call, &[])
            .await
            .expect("comm.send is handled");
        assert!(res.ok, "comm.send failed: {}", res.output);
        let receipt: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        let spawned_tid = receipt["autoFixTaskId"].as_str().unwrap();
        let spawned = rt.get_task(spawned_tid).unwrap().snapshot;
        assert_eq!(spawned.parent_task_id, None);
        assert_eq!(spawned.creator_id.as_deref(), Some("p1:explicit"));
        assert_eq!(
            spawned.agent_key.as_deref(),
            Some("p1:explicit"),
            "autoFix targeting Explicit must coalesce on Explicit control plane, never bypass to Implicit"
        );

        // Put Explicit into Waiting (`ask.user`) and fire repeated `comm.send(autoFix=true)`: must NOT
        // spawn duplicate Explicit or Implicit tasks and must deduplicate the Priority Inbox item.
        rt.escalate_task_blocked(
            spawned_tid,
            ha_types::ApprovalKind::Feedback,
            "请用户确认下一步？",
            "p1:explicit",
        )
        .unwrap();
        for _ in 0..3 {
            let r2 = rt
                .handle_kernel_tool(&mem_tid, &mem_task.snapshot, "p1:memory", &call, &[])
                .await
                .unwrap();
            assert!(r2.ok);
            let rec2: serde_json::Value = serde_json::from_str(&r2.output).unwrap();
            assert_eq!(rec2["autoFixTaskId"].as_str(), Some(spawned_tid));
        }
        let non_mem_tasks: Vec<_> = rt
            .list_tasks(Some("p1"))
            .into_iter()
            .filter(|t| t.snapshot.agent_key.as_deref() != Some("p1:memory"))
            .collect();
        assert_eq!(
            non_mem_tasks.len(),
            1,
            "repeated comm.send(autoFix=true) while Explicit is Waiting must spawn 0 duplicate tasks"
        );
        let inbox = rt.list_inbox_items(Some("p1:explicit"), None, true);
        let matching_inbox = inbox
            .iter()
            .filter(|it| {
                it.dedupe_key.as_deref() == Some("comm:p1:memory:p1:explicit:巡检异常修复")
            })
            .count();
        assert_eq!(
            matching_inbox, 1,
            "Priority Inbox item must be deduplicated"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
