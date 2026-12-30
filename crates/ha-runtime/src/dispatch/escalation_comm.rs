use super::{
    err_outcome, err_text, ok_payload, ok_text, BoxToolFuture, DispatchArgsExt, KernelToolCtx,
};
use crate::CreateTrustLevel;
use crate::{ChatPresentationsAppendInput, EscalateBlockedOptionsInput, RecordTaskInput};
use ha_operators::fsm::AgentErrorCode;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{TaskStage, DEFAULT_CEO_AGENT_KEY};
use serde_json::json;
use std::sync::Arc;

pub(super) fn op_qqbot_send(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let meta = ctx
            .rt
            .qqbot_sender_meta_for(Some(ctx.holder), None, Some(ctx.task_id));
        let normalized_text = ctx
            .args
            .str("text")
            .map(|raw| match meta.address.as_deref() {
                Some(addr) => ha_operators::qqbot_op::ensure_qq_sender_header(raw, addr),
                None => raw.to_string(),
            });
        ctx.rt
            .qqbot_send_with_meta(
                normalized_text.as_deref(),
                ctx.args.str("imagePath"),
                ctx.args.str("filePath"),
                ctx.args.str("fileName"),
                Some(&meta),
            )
            .await
            .map(|v| ok_text(v.to_string()))
            .map_err(|e| err_text(AgentErrorCode::OperationFailed, &format!("qqbot.send 失败：{e}")))?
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
    ok_payload(json!({ "escalated": true, "task": t }))
}

pub(super) fn op_approval_decision(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let target_tid = ctx.args.str_or("taskId", ctx.task_id);
        let note = ctx.args.str("note").or_else(|| ctx.args.str("reason"));
        let grant_write_scope = {
            let primary = ctx.args.opt_str_vec("grantWriteScope");
            if primary.is_empty() {
                ctx.args.opt_str_vec("grant_write_scope")
            } else {
                primary
            }
        };
        let decision = ha_operators::fsm::resolve_approval_tool_decision(&ctx.call.name)
            .ok_or_else(|| {
                err_text(
                    AgentErrorCode::InvalidInput,
                    &format!("unsupported approval decision tool `{}`", ctx.call.name),
                )
            })?;
        let remember_for_project = ctx
            .args
            .alias_bool_or(&["rememberForProject", "remember_for_project"], false);
        match ctx
            .rt
            .resolve_task_approval_decision_with_scope_and_remember(
                target_tid,
                decision,
                ctx.holder,
                note,
                grant_write_scope,
                remember_for_project,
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
                if decision == "approve" {
                    receipt["writeScope"] = json!(resolution.task.snapshot.write_scope);
                }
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
                ok_payload(receipt)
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
    use serde_json::Value;
    let seqs: Vec<u64> = ctx
        .args
        .raw("seqs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let since_seq = ctx.args.opt_u64("sinceSeq");
    let from_agent_lower = ctx.args.trimmed("fromAgent").map(|s| s.to_lowercase());
    let keyword_lower = ctx.args.trimmed("keyword").map(|s| s.to_lowercase());
    let full = ctx.args.bool_or("full", false);
    let compact = ctx.args.bool_or("compact", !full && seqs.is_empty());
    let offset = ctx.args.u64_or("offset", 0) as usize;
    let limit = ctx.args.u64_or("limit", 20).clamp(1, 100) as usize;
    let char_offset = ctx.args.u64_or("charOffset", 0) as usize;
    let char_limit = ctx.args.u64_or("charLimit", 8_000).clamp(200, 11_000) as usize;

    let is_targeted_query = !seqs.is_empty()
        || since_seq.is_some()
        || from_agent_lower.is_some()
        || keyword_lower.is_some();
    let include_read = ctx.args.bool_or("includeRead", false) || is_targeted_query;
    let advance_cursor = !is_targeted_query;

    let mut entries = ctx
        .rt
        .read_agent_inbox_entries(ctx.holder, include_read, advance_cursor);
    if !seqs.is_empty() {
        let wanted: std::collections::HashSet<u64> = seqs.iter().copied().collect();
        entries.retain(|e| wanted.contains(&e.seq));
    }
    if let Some(after) = since_seq {
        entries.retain(|e| e.seq > after);
    }
    if let Some(from_q) = from_agent_lower.as_deref() {
        entries.retain(|e| {
            let sender = e
                .data
                .get("fromAgentKey")
                .or_else(|| e.data.get("from"))
                .and_then(Value::as_str)
                .unwrap_or("");
            sender.to_lowercase().contains(from_q)
        });
    }
    if let Some(kw) = keyword_lower.as_deref() {
        entries.retain(|e| {
            let subj = e.data.get("subject").and_then(Value::as_str).unwrap_or("");
            let msg = e.data.get("message").and_then(Value::as_str).unwrap_or("");
            let sender = e
                .data
                .get("fromAgentKey")
                .or_else(|| e.data.get("from"))
                .and_then(Value::as_str)
                .unwrap_or("");
            subj.to_lowercase().contains(kw)
                || msg.to_lowercase().contains(kw)
                || sender.to_lowercase().contains(kw)
        });
    }

    let total = entries.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let has_more = end < total;
    let page: Vec<Value> = entries[start..end]
        .iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .map(|mut val| {
            if let Some(data_obj) = val.get_mut("data").and_then(Value::as_object_mut) {
                if let Some(raw_msg) = data_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                {
                    if compact {
                        if raw_msg.chars().count() > 280 {
                            let (clipped, _) = pipeline_runtime::operators::parse_gate::truncate_chars(
                                &raw_msg,
                                280,
                                "...",
                            );
                            data_obj.insert("message".into(), Value::String(clipped));
                            data_obj.insert("messageTruncated".into(), Value::Bool(true));
                        }
                    } else if raw_msg.chars().count() > char_offset.saturating_add(char_limit)
                        || char_offset > 0
                    {
                        let total_chars = raw_msg.chars().count();
                        let s0 = char_offset.min(total_chars);
                        let e0 = s0.saturating_add(char_limit).min(total_chars);
                        let sliced: String =
                            raw_msg.chars().skip(s0).take(e0.saturating_sub(s0)).collect();
                        let m_more = e0 < total_chars;
                        data_obj.insert("message".into(), Value::String(sliced));
                        data_obj.insert("messageTotalChars".into(), Value::from(total_chars as u64));
                        data_obj.insert("messageHasMore".into(), Value::Bool(m_more));
                        if m_more {
                            data_obj.insert("messageNextCharOffset".into(), Value::from(e0 as u64));
                        }
                    }
                }
            }
            val
        })
        .collect();

    ok_payload(json!({
        "agentKey": ctx.holder,
        "total": total,
        "offset": start,
        "limit": limit,
        "count": page.len(),
        "hasMore": has_more,
        "nextOffset": has_more.then_some(end),
        "compact": compact,
        "messages": page,
    }))
}

pub(super) fn op_swarm_send(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let raw_task_id = ctx
            .args
            .alias_str(&["targetTaskId", "taskId"])
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_to_agent = ctx
            .args
            .alias_str(&["toAgentKey", "toAddress", "to"])
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if raw_task_id.is_none() && raw_to_agent.is_none() {
            return err_outcome(
                AgentErrorCode::InvalidInput,
                "swarm.send 缺少必填参数 targetTaskId。请使用 swarm.send(targetTaskId=\"task-xxx\", message=\"...\") 向活跃任务发送转向指令；若要给其他角色/Agent 发消息，请改用 comm.send(toAgentKey=\"...\", message=\"...\")。",
            );
        }
        let caller_proj = ha_types::project_id_from_agent_key(ctx.holder);
        let to_agent_differs = raw_to_agent.is_some_and(|to| !to.eq_ignore_ascii_case(ctx.holder));
        let to_is_same_project_implicit = raw_to_agent.is_some_and(|to| {
            let target_proj = ha_types::project_id_from_agent_key(to);
            !caller_proj.is_empty()
                && target_proj == caller_proj
                && ha_operators::fsm::is_implicit_agent_key(to)
        });
        let route_decision = ha_operators::fsm::evaluate_swarm_send_routing(
            ha_operators::fsm::SwarmSendRoutingFacts {
                has_task_id: raw_task_id.is_some(),
                task_id_is_self: raw_task_id == Some(ctx.task_id),
                has_to_agent_key: raw_to_agent.is_some(),
                to_agent_differs_from_caller: to_agent_differs,
                to_agent_is_same_project_implicit: to_is_same_project_implicit,
            },
        );
        let delivery_mode_raw = ctx
            .args
            .trimmed("deliveryMode")
            .map(str::to_ascii_lowercase);
        let can_wake = ctx.args.bool_or("wake", true);

        let resolved_target_tid: Option<String> = match route_decision {
            ha_operators::fsm::SwarmSendRouteDecision::DenySelfSend => {
                let inflight = ctx
                    .rt
                    .collect_project_inflight_tasks(ctx.task_id, ctx.caller_project_id());
                return err_outcome(
                    AgentErrorCode::InvalidInput,
                    &ha_operators::fsm::format_self_send_error_hint(&inflight),
                );
            }
            ha_operators::fsm::SwarmSendRouteDecision::RouteToTargetTaskId => {
                raw_task_id.map(str::to_string)
            }
            ha_operators::fsm::SwarmSendRouteDecision::RouteToSameProjectImplicitActiveTaskOrComm => {
                let should_direct = can_wake || delivery_mode_raw.as_deref() == Some("steer");
                should_direct
                    .then(|| raw_to_agent.and_then(|to| ctx.rt.find_active_implicit_root_task_id(to)))
                    .flatten()
            }
            ha_operators::fsm::SwarmSendRouteDecision::RouteViaCommSend => None,
        };

        if let Some(target_tid_owned) = resolved_target_tid {
            let target_tid = target_tid_owned.as_str();
            if let Some(req_goal_id) = ctx.args.opt_str_any(&["goalId", "goal_id"]) {
                ha_operators::goal_patch_op::validate_portfolio_goal_task_binding(
                    &ctx.snap.goal_patches,
                    req_goal_id,
                    target_tid,
                )
                .map_err(|m| err_text(AgentErrorCode::InvalidInput, &m))?;
            }
            use ha_operators::fsm::object_coupling_table::SWARM_DIRECTED_INPUT;
            let msg_opt = ctx.args.trimmed("message").filter(|s| !s.is_empty());
            let body_opt = ctx.args.trimmed("body").filter(|s| !s.is_empty());
            let dir_opt = ctx.args.trimmed("directive").filter(|s| !s.is_empty());
            let msg = match (route_decision, msg_opt, body_opt, dir_opt) {
                (
                    ha_operators::fsm::SwarmSendRouteDecision::RouteToSameProjectImplicitActiveTaskOrComm,
                    Some(m),
                    Some(b),
                    _,
                ) if b.chars().count() > m.chars().count() => b,
                (_, Some(m), _, _) => m,
                (_, None, _, Some(d)) => d,
                (_, None, Some(b), None) => b,
                (_, None, None, None) => {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        "swarm.send 指定 taskId 时必须提供非空 message（或 directive/body）内容。",
                    ));
                }
            };
            let existing = ctx.rt.get_task(target_tid).ok_or_else(|| {
                err_text(AgentErrorCode::ResourceNotFound, &format!("unknown task: {target_tid}"))
            })?;
            let delivery_mode = delivery_mode_raw;
            let action = ha_operators::fsm::evaluate_swarm_send_task_admission(
                ctx.holder,
                ctx.task_id,
                ctx.snap.policy_subagent_role().is_some(),
                &existing.snapshot,
                delivery_mode.as_deref(),
                !msg.trim().is_empty(),
                can_wake,
            )?;
            let explicit_delivery_id = ctx
                .args
                .opt_str_any(&["deliveryEventId", "deliveryId", "eventId", "correlationId"]);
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
                    return ok_payload(json!({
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
                    let snap = &steered.snapshot;
                    return ok_payload(json!({
                        "sent": true,
                        "steered": true,
                        "deliveryMode": "steer",
                        "taskId": target_tid,
                        "task": {
                            "taskId": snap.task_id,
                            "title": snap.title,
                            "status": snap.status,
                            "stage": snap.stage,
                            "ownerEpoch": snap.owner_epoch,
                            "activeCheckpointId": snap.active_checkpoint_id,
                            "updatedAt": snap.updated_at,
                        },
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::QueueBehindActiveTurn
                | ha_operators::fsm::SwarmSendTaskAction::SteerRunning => {
                    ctx.rt
                        .record_task_input_with_event_id(RecordTaskInput {
                            task_id: target_tid,
                            text: msg,
                            source: SWARM_DIRECTED_INPUT,
                            raw_user_text: None,
                            images: &[],
                            use_directive_field: false,
                            delivery_event_id: ev_id.as_deref(),
                        })
                        .map_err(|e| e.to_string())?;
                    let deferred = ctx.rt.defer_requeue_if_active(target_tid);
                    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                        ctx.rt
                            .write_scheduler()
                            .tasks
                            .insert(target_tid.to_string(), Arc::new(rebuilt));
                    }
                    if !deferred {
                        ctx.rt
                            .ensure_delivery_queued(target_tid)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_payload(json!({
                        "sent": true,
                        "queued": true,
                        "deliveryMode": "queue",
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::AppendAndEnsureQueued => {
                    ctx.rt
                        .record_task_input_with_event_id(RecordTaskInput {
                            task_id: target_tid,
                            text: msg,
                            source: SWARM_DIRECTED_INPUT,
                            raw_user_text: None,
                            images: &[],
                            use_directive_field: false,
                            delivery_event_id: ev_id.as_deref(),
                        })
                        .map_err(|e| e.to_string())?;
                    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                        ctx.rt
                            .write_scheduler()
                            .tasks
                            .insert(target_tid.to_string(), Arc::new(rebuilt));
                    }
                    if existing.snapshot.status == ha_types::TaskStatus::Created {
                        ctx.rt
                            .ensure_delivery_queued(target_tid)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_payload(json!({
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
                        .record_task_input_with_event_id(RecordTaskInput {
                            task_id: target_tid,
                            text: msg,
                            source: SWARM_DIRECTED_INPUT,
                            raw_user_text: None,
                            images: &[],
                            use_directive_field: false,
                            delivery_event_id: ev_id.as_deref(),
                        })
                        .map_err(|e| e.to_string())?;
                    if appended.is_some() {
                        ctx.rt
                            .reopen_task_by_actor(target_tid, ctx.holder)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_payload(json!({
                        "sent": true,
                        "resumed": appended.is_some(),
                        "deduplicated": appended.is_none(),
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::ResumeLive => {
                    let appended = ctx
                        .rt
                        .record_task_input_with_event_id(RecordTaskInput {
                            task_id: target_tid,
                            text: msg,
                            source: SWARM_DIRECTED_INPUT,
                            raw_user_text: None,
                            images: &[],
                            use_directive_field: false,
                            delivery_event_id: ev_id.as_deref(),
                        })
                        .map_err(|e| e.to_string())?;
                    if appended.is_some() {
                        ctx.rt
                            .resume_task_by_actor(target_tid, ctx.holder)
                            .map_err(|e| e.to_string())?;
                    }
                    return ok_payload(json!({
                        "sent": true,
                        "resumed": appended.is_some(),
                        "deduplicated": appended.is_none(),
                        "taskId": target_tid,
                    }));
                }
                ha_operators::fsm::SwarmSendTaskAction::RecordInputOnly => {
                    ctx.rt
                        .record_task_input_with_event_id(RecordTaskInput {
                            task_id: target_tid,
                            text: msg,
                            source: SWARM_DIRECTED_INPUT,
                            raw_user_text: None,
                            images: &[],
                            use_directive_field: false,
                            delivery_event_id: ev_id.as_deref(),
                        })
                        .map_err(|e| e.to_string())?;
                    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                        ctx.rt
                            .write_scheduler()
                            .tasks
                            .insert(target_tid.to_string(), Arc::new(rebuilt));
                    }
                    return ok_payload(json!({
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
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err_text(
                    AgentErrorCode::InvalidInput,
                    "comm.send 缺少必填参数 toAgentKey（禁止缺省默认发往 global:ceo）。",
                )
            })?;
        let msg_body = ctx
            .args
            .alias_str(&["message", "body", "directive"])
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
            return ok_payload(json!({
                "sent": res.ok,
                "remote": true,
                "targetMachineId": remote_dev_id,
                "targetMachineName": remote_nick,
                "resolvedTargetKey": resolved_target_key,
                "delivery": res,
            }));
        }
        let caller_proj = ha_types::project_id_from_agent_key(ctx.holder);
        let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
        let target_proj_str = ha_types::project_id_from_agent_key(to);
        let is_cross_proj = !target_proj_str.is_empty() && target_proj_str != caller_proj;
        let auto_fix = ctx.args.bool_or("autoFix", false);
        let wake = ctx.args.bool_or(
            "wake",
            ha_operators::fsm::default_wake_for_comm_tool(&ctx.call.name),
        );
        let target_role = ha_types::ConsoleAgentRole::from_agent_key(to);
        let route_rule = ha_operators::fsm::evaluate_comm_send_route(
            ha_operators::fsm::CommSendRouteFacts {
                is_cross_project: is_cross_proj,
                caller_role,
                target_role,
                auto_fix,
                caller_is_subagent: ctx.snap.policy_subagent_role().is_some(),
                caller_project_is_global: ha_types::is_global_project(caller_proj),
            },
        );
        if route_rule.disposition
            == ha_operators::fsm::CommSendTargetDisposition::DenyNonExplicitToCeo
        {
            let explicit_key = if !caller_proj.is_empty() {
                ha_types::default_explicit_agent_for_project(caller_proj)
            } else {
                "本项目显式 Agent".to_string()
            };
            return err_outcome(
                route_rule
                    .error_code
                    .unwrap_or(AgentErrorCode::CrossProjectAccessDenied),
                &format!(
                    "CEO 升级边界红线：内部子 Agent / 隐式 Agent（{}）禁止跨过本项目显式 Agent（{explicit_key}）直接向 global:ceo 发消息。",
                    ctx.holder
                ),
            );
        }
        if is_cross_proj && !ctx.rt.project_exists(target_proj_str) {
            return err_outcome(
                AgentErrorCode::ResourceNotFound,
                &format!("目标项目不存在：{target_proj_str}，拒绝发送跨项目消息"),
            );
        }
        if route_rule.disposition
            == ha_operators::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit
        {
            let explicit_key = ha_types::agent_key_for_project(
                target_proj_str,
                ha_types::ConsoleAgentRole::Explicit,
            );
            return err_outcome(
                route_rule
                    .error_code
                    .unwrap_or(AgentErrorCode::CrossProjectAccessDenied),
                &format!(
                    "跨项目封装红线：外部禁止直接向其他项目的隐式 Agent（{to}）发消息，请发送给目标项目的交互 Agent（{explicit_key}）。"
                ),
            );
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
            return ok_payload(json!({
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
                ha_operators::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit
                | ha_operators::fsm::CommSendTargetDisposition::DenyNonExplicitToCeo => {
                    return Err("comm.send 投递目标已被跨项目治理规则拒绝".to_string());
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
                "收到新的协作消息。请用 escalate.op(action=\"comm_inbox\") 查看正文，用 escalate.op(action=\"inbox\") 查看待办。".to_owned()
            };
            let explicit_delivery_id = ctx
                .args
                .opt_str_any(&["deliveryEventId", "deliveryId", "eventId", "correlationId"]);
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
                // Single External Ingress Routing: external role-addressed `comm.send` resolves
                // EXCLUSIVELY to the target role's sole external ingress session (never random `.find()`).
                let target_session_id = ctx.rt.resolve_external_ingress_session_id(&eff_owner);
                // Single-Runtime Explicit/CEO Coalescing driven by COMM_SEND_ROUTE_TABLE:
                // Match ALL live/open control-plane statuses (including Waiting/Blocked on ask.user)
                // within `target_session_id` so repeated `comm.send(wake/autoFix)` NEVER spawns
                // duplicate runtimes and NEVER leaks into a different session.
                let existing_single_rt = if route_rule.coalesce_single_runtime {
                    ctx.rt
                        .read_scheduler()
                        .tasks
                        .values()
                        .find(|t| {
                            !t.archived
                                && t.stage != Some(TaskStage::Closed)
                                && ha_types::normalize_session_id(t.session_id.as_deref())
                                    == target_session_id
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
                            .read_scheduler()
                            .tasks
                            .get(&existing_tid)
                            .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == eid))
                    });
                    let approval_pending = existing_status == ha_types::TaskStatus::Blocked
                        || (existing_status == ha_types::TaskStatus::Waiting
                            && has_pending_approval);
                    if !already_consumed && !approval_pending {
                        if existing_status == ha_types::TaskStatus::Waiting {
                            ctx.rt
                                .wake_task_with_correlated_input(
                                    &existing_tid,
                                    &directive,
                                    "comm_send_wake",
                                    None,
                                    "comm_send",
                                    resolved_delivery_id.as_deref(),
                                )
                                .map_err(|e| format!("唤醒等待态目标会话失败：{e}"))?;
                        } else {
                            ctx.rt
                                .record_task_input_with_event_id(RecordTaskInput {
                                    task_id: &existing_tid,
                                    text: &directive,
                                    source: "comm_send",
                                    raw_user_text: None,
                                    images: &[],
                                    use_directive_field: false,
                                    delivery_event_id: resolved_delivery_id.as_deref(),
                                })
                                .map_err(|e| format!("消息写入目标会话失败：{e}"))?;
                            if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(&existing_tid)
                            {
                                ctx.rt
                                    .write_scheduler()
                                    .tasks
                                    .insert(existing_tid.clone(), Arc::new(rebuilt));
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
                                session_id: Some(target_session_id.clone()),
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
                return ok_payload(json!({
                    "sent": true,
                    "to": to,
                    "targetSessionId": target_session_id,
                    "wokenTaskId": dispatched_task_id,
                    "autoFixTaskId": dispatched_task_id,
                }));
            }
        }
        ok_payload(json!({
            "sent": true,
            "to": to,
            "wokenTaskId": dispatched_task_id,
            "autoFixTaskId": dispatched_task_id,
        }))
    })
}

fn parse_table_spec_json(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> ha_operators::user_reply_op::UserReplyTableSpec {
    let caption = obj
        .get("caption")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let headers = obj
        .get("headers")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    let rows = obj
        .get("rows")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_array)
                .map(|r| {
                    r.iter()
                        .map(|v| match v {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Null => String::new(),
                            other => other.to_string(),
                        })
                        .collect::<Vec<String>>()
                })
                .collect::<Vec<Vec<String>>>()
        })
        .unwrap_or_default();
    ha_operators::user_reply_op::UserReplyTableSpec {
        caption,
        headers,
        rows,
    }
}

fn validate_and_resolve_presented_items(
    ctx: &KernelToolCtx<'_>,
    items: &mut [ha_operators::user_reply_op::PresentedItem],
) -> Result<(), String> {
    let hint_cwd = ctx.snap.workspace_cwd.as_deref();
    for item in items.iter_mut() {
        if !ha_operators::user_reply_op::present_kind_requires_existing_file(&item.kind) {
            continue;
        }
        let Some(raw_path) = parse_gate::first_non_empty(&[item.path.as_deref()]) else {
            continue;
        };
        let Some(resolved) = ctx.rt.resolve_doc_path_in_workspaces(raw_path, hint_cwd) else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!("无法呈现不存在的文件：{raw_path}，请先确认文件已落盘"),
            ));
        };
        if !resolved.is_file() {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!("呈现路径不是普通文件：{raw_path}"),
            ));
        }
        let canonical = resolved.canonicalize().unwrap_or(resolved);
        item.path = Some(canonical.display().to_string());
    }
    Ok(())
}

pub(super) fn op_user_present(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if !ha_operators::fsm::lookup_role_policy_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
    )
    .can_emit_user_chat
    {
        return err_outcome(
            AgentErrorCode::RoleToolNotAllowed,
            "user.present 仅允许交互 Agent、技术大师或全局 CEO 在面向用户的会话中调用。",
        );
    }

    let raw_args = &ctx.call.arguments;
    let opt_str = |map: &std::collections::BTreeMap<String, serde_json::Value>, key: &str| {
        map.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let opt_obj_str = |obj: &serde_json::Map<String, serde_json::Value>, key: &str| {
        obj.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let title = opt_str(raw_args, "title");
    let message = opt_str(raw_args, "message");
    let mut raw_items: Vec<ha_operators::user_reply_op::RawPresentItemInput> = Vec::new();

    if let Some(arr) = raw_args.get("items").and_then(serde_json::Value::as_array) {
        for entry in arr {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let table = obj
                .get("table")
                .and_then(serde_json::Value::as_object)
                .map(parse_table_spec_json)
                .or_else(|| {
                    if obj.contains_key("headers") {
                        Some(parse_table_spec_json(obj))
                    } else {
                        None
                    }
                });
            raw_items.push(ha_operators::user_reply_op::RawPresentItemInput {
                kind: opt_obj_str(obj, "kind"),
                title: opt_obj_str(obj, "title"),
                label: opt_obj_str(obj, "label"),
                description: opt_obj_str(obj, "description"),
                caption: opt_obj_str(obj, "caption"),
                path: opt_obj_str(obj, "path"),
                html: opt_obj_str(obj, "html"),
                content: opt_obj_str(obj, "content"),
                code: opt_obj_str(obj, "code"),
                url: opt_obj_str(obj, "url"),
                table,
            });
        }
    }

    if let Some(arr) = raw_args.get("files").and_then(serde_json::Value::as_array) {
        for entry in arr {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(path) = opt_obj_str(obj, "path") else {
                continue;
            };
            raw_items.push(ha_operators::user_reply_op::RawPresentItemInput {
                label: opt_obj_str(obj, "label"),
                description: opt_obj_str(obj, "description"),
                path: Some(path),
                ..Default::default()
            });
        }
    }

    let mut batch = ha_operators::user_reply_op::normalize_present_batch(
        title.as_deref(),
        message.as_deref(),
        &raw_items,
    )
    .map_err(|msg| err_text(AgentErrorCode::InvalidInput, &msg))?;

    validate_and_resolve_presented_items(ctx, &mut batch.items)?;

    let focus = ctx.args.trimmed("focus").or(title.as_deref());
    if let Some(f) = focus {
        ctx.rt.set_task_live_focus(ctx.task_id, f);
    }

    let kinds: Vec<String> = batch.items.iter().map(|i| i.kind.clone()).collect();
    let count = batch.items.len();
    let presentations_json = (!batch.items.is_empty())
        .then(|| serde_json::to_value(&batch.items).ok())
        .flatten();
    let content_for_chat = if batch.hide_fallback_content {
        batch.fallback_text.as_str()
    } else {
        batch.prose_text.as_str()
    };
    ctx.rt
        .append_chat_with_presentations(ChatPresentationsAppendInput {
            role: "assistant",
            content: content_for_chat,
            agent_key: Some(ctx.holder),
            task_id: Some(ctx.task_id),
            images: &[],
            presentations: presentations_json,
            hide_fallback_content: batch.hide_fallback_content,
        });
    ctx.rt.maybe_stamp_charter_explore_on_user_output(
        ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
        ctx.snap.subagent_role.is_some() || ctx.snap.is_tech_master_mode(),
        ctx.caller_project_id(),
        content_for_chat,
        false,
    );
    let user_correction_memory_task_id = super::parse_needs_user_correction_flag(&ctx.call.arguments)
        .then(|| {
            ctx.rt.trigger_user_correction_memory_analysis(
                ctx.snap,
                ctx.holder,
                "user.present",
                Some(content_for_chat),
            )
        })
        .flatten();

    ok_payload(json!({
        "presented": true,
        "count": count,
        "kinds": kinds,
        "focus": focus,
        "agentKey": ctx.holder,
        "items": batch.items,
        "userCorrectionMemoryTaskId": user_correction_memory_task_id,
    }))
}

pub(super) fn op_user_reply(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if !ha_operators::fsm::lookup_role_policy_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
    )
    .can_emit_user_chat
    {
        return err_outcome(
            AgentErrorCode::RoleToolNotAllowed,
            "user.reply 仅允许交互 Agent、技术大师或全局 CEO 在面向用户的会话中调用。",
        );
    }

    let raw_args = &ctx.call.arguments;
    let opt_str_field = |key: &str| -> Option<String> {
        raw_args
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let title = opt_str_field("title");
    let message = opt_str_field("message");
    let html_path = opt_str_field("htmlPath").or_else(|| opt_str_field("html_path"));
    let markdown_path = opt_str_field("markdownPath").or_else(|| opt_str_field("markdown_path"));
    let html = opt_str_field("html");
    let url = opt_str_field("url");
    let mermaid = opt_str_field("mermaid");

    let table = raw_args
        .get("table")
        .and_then(serde_json::Value::as_object)
        .map(parse_table_spec_json);

    let files = raw_args
        .get("files")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    let path = obj.get("path")?.as_str()?.trim();
                    if path.is_empty() {
                        return None;
                    }
                    let label = obj
                        .get("label")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    Some(ha_operators::user_reply_op::UserReplyFileSpec {
                        label,
                        path: path.to_string(),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let images = ctx.args.opt_str_vec("images");
    let has_table = table.is_some();
    let has_html = html_path.is_some() || html.is_some();
    let has_markdown = markdown_path.is_some();
    let file_count = files.len();
    let image_count = images.len();

    let input = ha_operators::user_reply_op::UserReplyPresentationInput {
        title: title.clone(),
        message,
        table,
        html_path,
        markdown_path,
        html,
        url,
        mermaid,
        files,
        images,
    };
    let mut batch = ha_operators::user_reply_op::build_present_batch_from_user_reply(&input)
        .map_err(|msg| err_text(AgentErrorCode::InvalidInput, &msg))?;

    if !batch.items.is_empty() {
        validate_and_resolve_presented_items(ctx, &mut batch.items)?;
    }

    let kind = ctx.args.str_or("kind", "progress");
    let focus = ctx.args.trimmed("focus").or(title.as_deref());
    if let Some(f) = focus {
        ctx.rt.set_task_live_focus(ctx.task_id, f);
    }
    let presentations_json = (!batch.items.is_empty())
        .then(|| serde_json::to_value(&batch.items).ok())
        .flatten();
    let content_for_chat = if batch.items.is_empty() || !batch.hide_fallback_content {
        batch.prose_text.as_str()
    } else {
        batch.fallback_text.as_str()
    };
    ctx.rt
        .append_chat_with_presentations(ChatPresentationsAppendInput {
            role: "assistant",
            content: content_for_chat,
            agent_key: Some(ctx.holder),
            task_id: Some(ctx.task_id),
            images: &[],
            presentations: presentations_json,
            hide_fallback_content: batch.hide_fallback_content,
        });
    let user_correction_memory_task_id =
        super::parse_needs_user_correction_flag(&ctx.call.arguments)
            .then(|| {
                ctx.rt.trigger_user_correction_memory_analysis(
                    ctx.snap,
                    ctx.holder,
                    "user.reply",
                    Some(content_for_chat),
                )
            })
            .flatten();
    ok_payload(json!({
        "replied": true,
        "kind": kind,
        "focus": focus,
        "hasTable": has_table,
        "hasHtml": has_html,
        "hasMarkdown": has_markdown,
        "fileCount": file_count,
        "imageCount": image_count,
        "presentedCount": batch.items.len(),
        "agentKey": ctx.holder,
        "userCorrectionMemoryTaskId": user_correction_memory_task_id,
    }))
}

pub(super) fn op_ask_user(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
    let options = ctx.args.option_labels("options");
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
    ctx.rt.maybe_stamp_charter_explore_on_user_output(
        caller_role,
        ctx.snap.subagent_role.is_some() || ctx.snap.is_tech_master_mode(),
        ctx.caller_project_id(),
        &formatted_q,
        false,
    );
    if !ctx.rt.is_active_ceo_node() {
        let q = formatted_q.as_str();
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
        let user_correction_memory_task_id =
            super::parse_needs_user_correction_flag(&ctx.call.arguments)
                .then(|| {
                    ctx.rt.trigger_user_correction_memory_analysis(
                        ctx.snap,
                        ctx.holder,
                        "ask.user",
                        Some(q),
                    )
                })
                .flatten();
        return ok_payload(json!({
            "waiting": true,
            "routedVia": "ask.agent",
            "targetAgent": DEFAULT_CEO_AGENT_KEY,
            "question": q,
            "options": options,
            "userCorrectionMemoryTaskId": user_correction_memory_task_id,
        }));
    }
    let multi_select = ctx
        .args
        .alias_bool_or(&["multiSelect", "isMultiSelect", "multi_select"], false);
    ctx.rt
        .escalate_task_blocked_with_options_ex(EscalateBlockedOptionsInput {
            task_id: ctx.task_id,
            kind: ha_types::ApprovalKind::Feedback,
            reason: &formatted_q,
            options: &options,
            requested_by: ctx.holder,
            multi_select: multi_select,
            capability: None,
        })
        .map_err(|e| e.to_string())?;
    let user_correction_memory_task_id =
        super::parse_needs_user_correction_flag(&ctx.call.arguments)
            .then(|| {
                ctx.rt.trigger_user_correction_memory_analysis(
                    ctx.snap,
                    ctx.holder,
                    "ask.user",
                    Some(&formatted_q),
                )
            })
            .flatten();
    ok_payload(json!({
        "waiting": true,
        "question": formatted_q,
        "options": options,
        "multiSelect": multi_select,
        "userCorrectionMemoryTaskId": user_correction_memory_task_id,
    }))
}

pub(super) fn op_ask_agent(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false);
    let is_remote_node = !ctx.rt.is_active_ceo_node();
    let has_upstream_creator = ctx
        .snap
        .creator_id
        .as_deref()
        .map(|c| !c.is_empty() && c != "user")
        .unwrap_or(false);
    if ha_operators::fsm::evaluate_ask_agent_admission(
        caller_policy.can_manage_global_workspace,
        is_remote_node,
        has_upstream_creator,
    ) == ha_operators::fsm::AskAgentAdmissionVerdict::DenyCeoDirectHumanSession
    {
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
    let pending_approval = projected.snapshot.pending_approval.as_ref();
    let current_approver = pending_approval.map(|a| a.current_approver.as_str());
    let approval_id = pending_approval
        .map(|a| a.approval_id.as_str())
        .unwrap_or("unknown");
    // Avoid duplicate agent-comm spam when `escalate_task_agent_ask` already notified the same approver.
    if current_approver != Some(issuer.as_str()) {
        ctx.rt
            .send_agent_comm(
                ctx.holder,
                &issuer,
                &format!("待上游决策 / 审批（{}）", ctx.snap.title),
                q,
            )
            .map_err(|e| e.to_string())?;
    }
    // Wake the live parent Implicit orchestrator directly so it can adjudicate its own subagent's ask
    // without blocking behind Explicit's human approval queue.
    if ctx.snap.subagent_role.is_some() {
        if let Some(parent_tid) = ctx.snap.parent_task_id.as_deref() {
            let parent_is_live_implicit = {
                let st = ctx.rt.read_scheduler();
                st.tasks.get(parent_tid).is_some_and(|p| {
                    !p.archived
                        && !p.status.is_terminal()
                        && p.agent_key
                            .as_deref()
                            .is_some_and(ha_operators::fsm::is_implicit_agent_key)
                })
            };
            if parent_is_live_implicit {
                let event_id = format!("subagent_ask:{}:{approval_id}", ctx.task_id);
                let msg = format!(
                    "[子任务请示] 子任务「{}」（`{}`）发起 ask.agent 请示：\n{q}\n\n可直接裁决：\n- `escalate.op(action=\"approve\", taskId=\"{}\", note=\"...\", grantWriteScope=[...])`\n- `escalate.op(action=\"reject\", taskId=\"{}\", note=\"...\")`",
                    ctx.snap.title, ctx.task_id, ctx.task_id, ctx.task_id
                );
                if let Err(err) = ctx.rt.deliver_and_wake_task(
                    crate::task_lifecycle::SessionDeliveryRequest {
                        task_id: parent_tid,
                        title: "子任务请示",
                        directive: &msg,
                        formatted_text: None,
                        raw_user_text: Some(&msg),
                        ticket_id: None,
                        images: &[],
                        banner_tag: "子任务请示",
                        reopen_reason: "子任务请示",
                        input_source: "ticket_wakeup",
                        delivery_event_id: Some(&event_id),
                        wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::Enqueue {
                            drain_immediately: true,
                            park_on_approval_wait: false,
                        },
                    },
                ) {
                    eprintln!(
                        "[ha-runtime][ask.agent] failed to wake parent implicit task {parent_tid} for {}: {err}",
                        ctx.task_id
                    );
                }
            }
        }
    }
    let relay_target = pending_approval
        .map(|a| a.origin_initiator.clone())
        .unwrap_or_else(|| issuer.clone());
    ok_payload(json!({
        "waiting": true,
        "targetAgent": issuer,
        "relayExplicitAgent": relay_target,
        "question": q,
        "options": options,
    }))
}

use pipeline_runtime::operators::parse_gate;

#[cfg(test)]
mod tests {
    use crate::{CreateTrustLevel, TaskCreateInput};
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{agent_key_for_project, ConsoleAgentRole, SubagentRole, ToolCall};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn swarm_send_steer_returns_compact_task_receipt() {
        let base_tmp = std::path::PathBuf::from(ha_types::test_tmp_root());
        std::fs::create_dir_all(&base_tmp).expect("create temp root");
        let tmp = tempfile::tempdir_in(&base_tmp).expect("create tempdir");
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create ws");
        std::fs::write(ws_dir.join("a.txt"), "hello").expect("write a.txt");

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "SwarmSendCompactProj").unwrap();
        let proj_id = proj.id;
        let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Steer parent".into(),
                    directive: "orchestrate child".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create parent");

        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "Steer child".into(),
                    directive: "child work".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some(explicit_key.clone()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create child");

        let mk_args = |v: Value| -> BTreeMap<String, Value> {
            v.as_object()
                .unwrap()
                .iter()
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect()
        };

        let save_res = rt
            .handle_kernel_tool(
                &child.snapshot.task_id,
                &child.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "cs-steer".into(),
                    name: "checkpoint.save".into(),
                    arguments: mk_args(json!({
                        "title": "Before steer",
                        "conclusion": "Checkpoint captured",
                    })),
                },
                &[],
            )
            .await
            .expect("checkpoint.save");
        assert!(save_res.ok, "checkpoint.save failed: {}", save_res.output);

        let mut start_data = BTreeMap::new();
        start_data.insert("holder".into(), json!(explicit_key));
        rt.store
            .append(
                &rt.store.journal_path(&child.snapshot.task_id),
                "task.started",
                start_data,
            )
            .expect("append task.started");
        let rebuilt = rt
            .store
            .rebuild_task_snapshot(&child.snapshot.task_id)
            .expect("rebuild child snapshot");
        rt.cache_task_snapshot(&child.snapshot.task_id, rebuilt);
        rt.write_scheduler()
            .active
            .insert(child.snapshot.task_id.clone());

        let steer_res = rt
            .handle_kernel_tool(
                &parent.snapshot.task_id,
                &parent.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "ss-steer".into(),
                    name: "swarm.send".into(),
                    arguments: mk_args(json!({
                        "taskId": child.snapshot.task_id,
                        "message": "adjust scope",
                        "deliveryMode": "steer",
                    })),
                },
                &[],
            )
            .await
            .expect("swarm.send steer");
        assert!(steer_res.ok, "swarm.send steer failed: {}", steer_res.output);
        let v: Value = serde_json::from_str(&steer_res.output).unwrap();
        assert_eq!(v["sent"], true, "got: {v}");
        assert_eq!(v["steered"], true, "got: {v}");
        assert_eq!(v["deliveryMode"], "steer", "got: {v}");
        assert_eq!(v["task"]["taskId"], child.snapshot.task_id);
        assert!(v["task"].get("ownerEpoch").is_some());
        assert!(v["task"].get("checkpoints").is_none());
        assert!(v["task"].get("accountedDeliverySources").is_none());
        assert!(v["task"].get("availableOperations").is_none());
        assert!(v["task"].get("workspaceFingerprint").is_none());
    }
}
