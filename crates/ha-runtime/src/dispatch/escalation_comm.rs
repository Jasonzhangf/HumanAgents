use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{TaskSnapshot, TaskStage, ToolCall, DEFAULT_CEO_AGENT_KEY};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub(super) async fn handle_escalation_comm_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
    ) -> Option<ha_types::ToolResult> {
        let ok = |out: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: out,
            semantic: None,
        };
        let err = |msg: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg,
            semantic: None,
        };
        match call.name.as_str() {
            "qqbot.send" => {
                let text = call.arguments.get("text").and_then(|v| v.as_str());
                let image_path = call.arguments.get("imagePath").and_then(|v| v.as_str());
                let file_path = call.arguments.get("filePath").and_then(|v| v.as_str());
                let file_name = call.arguments.get("fileName").and_then(|v| v.as_str());
                match self.qqbot_send(text, image_path, file_path, file_name).await {
                    Ok(v) => Some(ok(v.to_string())),
                    Err(e) => Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("qqbot.send 失败：{e}"),
                    ))),
                }
            }
            "permission.request" => {
                let Some(reason) = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Some(err(
                        "permission.request 缺少必填参数 reason：框架不自动填充默认审批理由。"
                            .to_string(),
                    ));
                };
                match self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Permission,
                    reason,
                    holder,
                ) {
                    Ok(t) => Some(ok(json!({ "escalated": true, "task": t }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "approval.approve" | "approval.reject" | "approval.escalate" => {
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let note = call.arguments.get("note").and_then(|v| v.as_str());
                let decision = match call.name.as_str() {
                    "approval.approve" => "approve",
                    "approval.reject" => "reject",
                    _ => "escalate",
                };
                // The receipt reports what the decision actually did (`outcome`), never what the
                // caller asked for: an agent-layer approval of a human-only capability is a refusal,
                // so it must not come back as `decision: "approve"`.
                match self
                    .resolve_task_approval_decision(
                        target_tid,
                        decision,
                        holder,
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
                                .unwrap_or_else(|| holder.to_string()),
                            "task": resolution.task,
                        });
                        match outcome.refused_capability() {
                            Some(cap) => {
                                receipt["capability"] = json!(cap);
                                receipt["reason"] = json!(cap.agent_approval_limitation());
                                // Separate "why the approver could not grant it" from "who holds it
                                // now" as structured facts instead of leaving them to prose.
                                receipt["refusedBy"] = json!("approver_lacks_capability");
                                receipt["nowPendingOn"] = json!(receipt["approver"]
                                    .as_str()
                                    .unwrap_or("human"));
                                // What this call did for the requester: nothing was dispatched, but
                                // the refusal is on the task journal in the one form the executor's
                                // next turn reads. Not a claim that the executor has woken up.
                                receipt["executorDirective"] = json!("handed_over");
                            }
                            None => {
                                if let Some(n) = note {
                                    receipt["note"] = json!(n);
                                }
                            }
                        }
                        Some(ok(receipt.to_string()))
                    }
                    Err(e) => Some(err(json!({
                        "ok": false,
                        "decision": decision,
                        "applied": false,
                        "error": e.to_string(),
                    })
                    .to_string())),
                }
            }
            "comm.inbox" => {
                let include_read = call
                    .arguments
                    .get("includeRead")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let msgs = self.read_agent_inbox_unread(holder, include_read);
                Some(ok(json!({ "agentKey": holder, "count": msgs.len(), "messages": msgs }).to_string()))
            }
            "comm.send" => {
                let to = call
                    .arguments
                    .get("toAgentKey")
                    .or_else(|| call.arguments.get("toAddress"))
                    .or_else(|| call.arguments.get("to"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
                // Support canonical `machine.workspace` / `nickname.workspace` / `machine.ceo` addressing
                if let Some((remote_dev_id, remote_nick, resolved_target_key)) =
                    self.resolve_machine_workspace_address(to)
                {
                    let subject = call
                        .arguments
                        .get("subject")
                        .and_then(|v| v.as_str())
                        .unwrap_or("跨机器消息");
                    let body = call
                        .arguments
                        .get("body")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let payload = json!({
                        "fromAgentKey": holder,
                        "toAgentKey": resolved_target_key,
                        "subject": subject,
                        "body": body,
                    });
                    return match self
                        .send_remote_envelope(&remote_dev_id, "comm.send", payload, "durable_queue")
                        .await
                    {
                        Ok(res) => Some(ok(json!({
                            "sent": res.ok,
                            "remote": true,
                            "targetMachineId": remote_dev_id,
                            "targetMachineName": remote_nick,
                            "resolvedTargetKey": resolved_target_key,
                            "delivery": res,
                        })
                        .to_string())),
                        Err(e) => Some(err(format!(
                            "跨机器消息投递到 {remote_dev_id} 失败：{e}"
                        ))),
                    };
                }
                let caller_proj = ha_types::project_id_from_agent_key(holder);
                let target_proj_str = ha_types::project_id_from_agent_key(to);
                let is_cross_proj = !target_proj_str.is_empty() && target_proj_str != caller_proj;
                let auto_fix = call
                    .arguments
                    .get("autoFix")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let target_role = ha_types::ConsoleAgentRole::from_agent_key(to);
                let route_rule = ha_operators::fsm::evaluate_comm_send_route(
                    is_cross_proj,
                    target_role,
                    auto_fix,
                );
                if is_cross_proj && !self.project_exists(target_proj_str) {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                        &format!("目标项目不存在：{target_proj_str}，拒绝发送跨项目消息"),
                    )));
                }
                if route_rule.disposition
                    == ha_operators::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit
                {
                    let explicit_key = ha_types::agent_key_for_project(
                        target_proj_str,
                        ha_types::ConsoleAgentRole::Explicit,
                    );
                    return Some(err(ha_operators::fsm::format_agent_error(
                        route_rule
                            .error_code
                            .unwrap_or(ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied),
                        &format!(
                            "跨项目封装红线：外部禁止直接向其他项目的隐式 Agent（{to}）发消息，请发送给目标项目的显式 Agent（{explicit_key}）。"
                        ),
                    )));
                }
                if let Some((remote_dev_id, remote_dev_name)) = self.remote_machine_for_project(target_proj_str) {
                    let subject = call
                        .arguments
                        .get("subject")
                        .and_then(|v| v.as_str())
                        .unwrap_or("跨机器协作消息");
                    let body = call
                        .arguments
                        .get("body")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let payload = json!({
                        "toAgentKey": to,
                        "fromAgentKey": holder,
                        "subject": subject,
                        "body": body,
                    });
                    return match self
                        .send_remote_envelope(&remote_dev_id, "comm.send", payload, "durable_queue")
                        .await
                    {
                        Ok(res) => Some(ok(json!({
                            "sent": res.ok,
                            "remote": true,
                            "targetMachineId": remote_dev_id,
                            "targetMachineName": remote_dev_name,
                            "delivery": res,
                        })
                        .to_string())),
                        Err(e) => Some(err(format!(
                            "跨机器消息投递到 {remote_dev_id} 失败：{e}"
                        ))),
                    };
                }
                let subject = call
                    .arguments
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Agent 通知");
                let body = call
                    .arguments
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let wake = call
                    .arguments
                    .get("wake")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let auto_fix = call
                    .arguments
                    .get("autoFix")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Err(e) = self.send_agent_comm(holder, to, subject, body) {
                    return Some(err(e.to_string()));
                }
                self.append_chat(
                    "system",
                    &format!("[来自 {holder} · {subject}] {body}"),
                    Some(to),
                    Some(task_id),
                    &[],
                );
                let mut dispatched_task_id = None;
                if auto_fix || wake {
                    let target_proj = if !target_proj_str.is_empty() {
                        Some(target_proj_str.to_string())
                    } else {
                        snap.project_id.clone()
                    };
                    let target_cwd = target_proj
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid));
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
                        ha_operators::fsm::CommSendTargetDisposition::DeliverDirect => {
                            to.to_string()
                        }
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
                        format!("收到来自 {holder} 的自动修复请求，请核查并处理：\n{body}")
                    } else {
                        format!("[来自 {holder} · {subject}]\n{body}")
                    };
                    // Single-Runtime Explicit/CEO Coalescing driven by COMM_SEND_ROUTE_TABLE.
                    let existing_single_rt = if route_rule.coalesce_single_runtime {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks
                            .values()
                            .find(|t| {
                                !t.archived
                                    && t.stage != Some(TaskStage::Closed)
                                    && matches!(
                                        t.status,
                                        ha_types::TaskStatus::Running
                                            | ha_types::TaskStatus::Queued
                                            | ha_types::TaskStatus::Created
                                    )
                                    && (t.current_owner.as_deref() == Some(eff_owner.as_str())
                                        || t.agent_key.as_deref() == Some(eff_owner.as_str()))
                            })
                            .map(|t| t.task_id.clone())
                    } else {
                        None
                    };
                    if let Some(existing_tid) = existing_single_rt {
                        let mut inp = std::collections::BTreeMap::new();
                        inp.insert("text".into(), serde_json::Value::String(directive));
                        let _ = self
                            .store
                            .append(&self.store.journal_path(&existing_tid), "task.input", inp);
                        dispatched_task_id = Some(existing_tid);
                    } else {
                        let sender_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                        let policy = ha_operators::fsm::evaluate_comm_send_parent_policy(sender_role);
                        let parent_tid = policy
                            .attach_sender_as_parent
                            .then(|| task_id.to_string());
                        let eff_creator = match policy.creator_mode {
                            ha_operators::fsm::CommSendCreatorMode::Sender => holder.to_string(),
                            ha_operators::fsm::CommSendCreatorMode::TargetProjectExplicit => {
                                target_proj
                                    .as_deref()
                                    .map(|pid| {
                                        ha_types::agent_key_for_project(
                                            pid,
                                            ha_types::ConsoleAgentRole::Explicit,
                                        )
                                    })
                                    .unwrap_or_else(|| holder.to_string())
                            }
                        };
                        match self.create_task(
                            TaskCreateInput {
                                title,
                                directive,
                                project_id: target_proj,
                                parent_task_id: parent_tid,
                                creator_id: Some(eff_creator),
                                initial_owner: Some(eff_owner.clone()),
                                agent_key: Some(eff_owner),
                                workspace_cwd: target_cwd,
                                ..Default::default()
                            },
                            true,
            CreateTrustLevel::Internal,
                        ) {
                            Ok(t) => dispatched_task_id = Some(t.snapshot.task_id),
                            Err(e) => return Some(err(format!("消息已投递，但唤醒/派发失败：{e}"))),
                        }
                    }
                }
                Some(ok(json!({ "sent": true, "to": to, "wokenTaskId": dispatched_task_id, "autoFixTaskId": dispatched_task_id }).to_string()))
            }
            "user.reply" => {
                if !ha_operators::fsm::lookup_role_policy_for_key(
                    holder,
                    snap.subagent_role,
                    snap.is_design_member(),
                )
                .can_emit_user_chat
                {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                        "user.reply 仅允许显式 Agent 或全局 CEO 在面向用户的会话中调用。",
                    )));
                }
                let message = call
                    .arguments
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if message.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "user.reply 的 message 不能为空。",
                    )));
                }
                let kind = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("progress");
                let focus = call
                    .arguments
                    .get("focus")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(f) = focus {
                    self.set_task_live_focus(task_id, f);
                }
                self.append_chat("assistant", message, Some(holder), Some(task_id), &[]);
                Some(ok(json!({
                    "replied": true,
                    "kind": kind,
                    "focus": focus,
                    "agentKey": holder
                })
                .to_string()))
            }
            "ask.user" => {
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                // Remote (`local_president`) nodes NEVER ask the human directly — transparently
                // route upward through multi-level `ask.agent` -> Primary Global CEO.
                if !self.is_active_ceo_node() {
                    let q = call
                        .arguments
                        .get("question")
                        .and_then(|v| v.as_str())
                        .unwrap_or("需要全局 CEO 确认或裁决");
                    let options: Vec<String> = call
                        .arguments
                        .get("options")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    item.as_str()
                                        .or_else(|| item.get("label").and_then(|v| v.as_str()))
                                        .map(|s| s.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    return match self.escalate_task_agent_ask(task_id, q, &options, holder) {
                        Ok(_) => {
                            self.forward_remote_ask_to_active_ceo(
                                task_id,
                                &snap.title,
                                holder,
                                q,
                                &options,
                            );
                            Some(ok(json!({
                                "waiting": true,
                                "routedVia": "ask.agent",
                                "targetAgent": ha_types::DEFAULT_CEO_AGENT_KEY,
                                "question": q,
                                "options": options
                            })
                            .to_string()))
                        }
                        Err(e) => Some(err(e.to_string())),
                    };
                }
                // Single authoritative FSM gate (`TaskOp::AskUser`):
                // enforces role boundary (only Explicit/CEO/Auditor may ask human) and
                // blocks system-diagnostic noise, while letting Explicit/CEO freely escalate
                // genuine business showstoppers / missing external resources to human.
                if let Err(reason) = ha_operators::fsm::evaluate_task_transition(
                    snap,
                    ha_operators::fsm::TaskOp::AskUser,
                    &ha_operators::fsm::TaskOpContext {
                        caller_role: Some(caller_role),
                        ..Default::default()
                    },
                ) {
                    return Some(err(reason));
                }
                let Some(q) = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Some(err(
                        "ask.user 缺少必填参数 question：所有人类审批/提问内容必须由显式 Agent 明确填写，框架不做自动补全。"
                            .to_string(),
                    ));
                };
                let options: Vec<String> = call
                    .arguments
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.as_str()
                                    .or_else(|| item.get("label").and_then(|v| v.as_str()))
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let multi_select = call
                    .arguments
                    .get("multiSelect")
                    .or_else(|| call.arguments.get("isMultiSelect"))
                    .or_else(|| call.arguments.get("multi_select"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match self.escalate_task_blocked_with_options_ex(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    q,
                    &options,
                    holder,
                    multi_select,
                    None,
                ) {
                    Ok(_) => Some(ok(json!({ "waiting": true, "question": q, "options": options, "multiSelect": multi_select }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ask.agent" => {
                let caller_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(holder, None, false);
                let is_remote_node = !self.is_active_ceo_node();
                let is_from_remote_or_agent = snap
                    .creator_id
                    .as_deref()
                    .map(|c| !c.is_empty() && c != "user")
                    .unwrap_or(false);
                if caller_policy.can_manage_global_workspace
                    && !is_remote_node
                    && !is_from_remote_or_agent
                {
                    return Some(err(
                        "全局 CEO 处理人类直接会话时没有上游 Agent；请按紧急程度自行裁决并向用户汇报，确属紧急/不可抗力/高危决策才使用 ask.user。"
                            .to_string(),
                    ));
                }
                let Some(q) = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Some(err(
                        "ask.agent 缺少必填参数 question：框架不自动填充默认提问内容。".to_string(),
                    ));
                };
                let options: Vec<String> = call
                    .arguments
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.as_str()
                                    .or_else(|| item.get("label").and_then(|v| v.as_str()))
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let issuer = self.resolve_ticket_issuer(snap);
                match self.escalate_task_agent_ask(task_id, q, &options, holder) {
                    Ok(projected) => {
                        if is_remote_node && caller_policy.is_control_plane_slot {
                            self.forward_remote_ask_to_active_ceo(
                                task_id,
                                &snap.title,
                                holder,
                                q,
                                &options,
                            );
                        }
                        let _ = self.send_agent_comm(
                            holder,
                            &issuer,
                            &format!("待上游决策 / 审批（{}）", snap.title),
                            q,
                        );
                        let relay_target = projected
                            .snapshot
                            .pending_approval
                            .as_ref()
                            .map(|a| a.origin_initiator.clone())
                            .unwrap_or_else(|| issuer.clone());
                        self.append_chat(
                            "system",
                            &format!("[来自 {holder} 的待确认请求] {q}"),
                            Some(&relay_target),
                            Some(task_id),
                            &[],
                        );
                        Some(ok(json!({
                            "waiting": true,
                            "targetAgent": issuer,
                            "relayExplicitAgent": relay_target,
                            "question": q,
                            "options": options
                        })
                        .to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;

    /// End-to-end at the real tool entry: an agent-layer `approval.approve` on a human-only
    /// capability must come back with the true decision, never `"approve"`.
    #[tokio::test]
    async fn approve_receipt_reports_refusal_for_human_only_capability() {
        let dir = std::env::temp_dir()
            .join(format!("ha-approve-receipt-{}", uuid::Uuid::new_v4().simple()));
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

        let call = ha_types::ToolCall {
            call_id: "c-approve".into(),
            name: "approval.approve".into(),
            arguments: [("taskId".to_string(), json!(tid))].into_iter().collect(),
        };
        let res = rt
            .handle_escalation_comm_tool(&tid, &snap, "p1:explicit", &call)
            .await
            .expect("approval.approve is a kernel tool");
        assert!(res.ok, "the API call itself was accepted: {}", res.output);

        let receipt: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        let decision = receipt["decision"].as_str().unwrap();
        assert_eq!(
            decision, "approve_refused_capability",
            "receipt must report the refusal, got: {}",
            res.output
        );
        assert!(
            !decision.contains("approve\"") && decision != "approve",
            "receipt must never claim a plain approval: {}",
            res.output
        );
        // The human routing and the limitation reason must both be visible to the caller.
        assert_eq!(receipt["approver"].as_str(), Some("human"), "{}", res.output);
        assert_eq!(receipt["capability"].as_str(), Some("bulk_delete"), "{}", res.output);
        assert_eq!(receipt["requestedDecision"].as_str(), Some("approve"), "{}", res.output);
        assert!(
            receipt["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("不会授予删除能力"),
            "receipt must state what the approval does NOT unlock: {}",
            res.output
        );

        // Journal truth: the task is blocked on the human, not approved.
        let journal = rt.store.replay(&rt.store.journal_path(&tid));
        let last_blocked = journal
            .iter()
            .rev()
            .find(|e| e.kind == "task.blocked")
            .expect("refusal is journaled as task.blocked");
        assert_eq!(
            last_blocked.data["approval"]["currentApprover"].as_str(),
            Some("human")
        );
        assert!(
            !journal.iter().any(|e| e.kind == "task.approval_resolved"),
            "a refused capability must not journal an approval resolution"
        );
        assert_eq!(
            rt.get_task(&tid).unwrap().snapshot.status,
            ha_types::TaskStatus::Blocked
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_auto_fix_detaches_parent_task_so_child_never_orphans() {
        let dir = std::env::temp_dir().join(format!("ha-mem-autofix-{}", uuid::Uuid::new_v4().simple()));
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
            .handle_escalation_comm_tool(
                &mem_tid,
                &mem_task.snapshot,
                "p1:memory",
                &call,
            )
            .await
            .expect("comm.send is handled");
        assert!(res.ok, "comm.send failed: {}", res.output);
        let receipt: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        let spawned_tid = receipt["autoFixTaskId"].as_str().unwrap();
        let spawned = rt.get_task(spawned_tid).unwrap().snapshot;
        assert_eq!(spawned.parent_task_id, None, "Memory-spawned autoFix must not set Memory as parent_task_id");
        assert_eq!(spawned.creator_id.as_deref(), Some("p1:explicit"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
