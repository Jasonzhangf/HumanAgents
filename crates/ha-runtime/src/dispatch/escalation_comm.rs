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
                    Err(e) => Some(err(format!("qqbot.send 失败：{e}"))),
                }
            }
            "permission.request" => {
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("需要权限审批");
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
                match self
                    .resolve_task_approval(target_tid, decision, holder, note)
                    .await
                {
                    Ok(t) => Some(ok(json!({ "ok": true, "decision": decision, "task": t }).to_string())),
                    Err(e) => Some(err(e.to_string())),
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
                if is_cross_proj {
                    if !self.project_exists(target_proj_str) {
                        return Some(err(format!(
                            "目标项目不存在：{target_proj_str}，拒绝发送跨项目消息"
                        )));
                    }
                    if ha_types::ConsoleAgentRole::from_agent_key(to)
                        == ha_types::ConsoleAgentRole::Implicit
                    {
                        let explicit_key = ha_types::agent_key_for_project(
                            target_proj_str,
                            ha_types::ConsoleAgentRole::Explicit,
                        );
                        return Some(err(format!(
                            "跨项目封装红线：外部禁止直接向其他项目的隐式 Agent（{to}）发消息，请发送给目标项目的显式 Agent（{explicit_key}）。"
                        )));
                    }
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
                    let eff_owner = if is_cross_proj {
                        ha_types::agent_key_for_project(
                            target_proj_str,
                            ha_types::ConsoleAgentRole::Explicit,
                        )
                    } else if matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(to),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    ) && auto_fix
                    {
                        ha_types::sibling_agent_key(to, ha_types::ConsoleAgentRole::Implicit)
                    } else {
                        to.to_string()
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
                    // Single-Runtime Explicit/CEO Coalescing: if the target is CEO or Explicit and
                    // already has a live (Running/Queued/Created) runtime task, deliver via task.input
                    // to that single runtime instead of spawning extra Explicit runtimes.
                    let target_role = ha_types::ConsoleAgentRole::from_agent_key(&eff_owner);
                    let existing_single_rt = if matches!(
                        target_role,
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    ) {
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
                        match self.create_task(
                            TaskCreateInput {
                                title,
                                directive,
                                project_id: target_proj,
                                parent_task_id: Some(task_id.to_string()),
                                creator_id: Some(holder.to_string()),
                                initial_owner: Some(eff_owner.clone()),
                                agent_key: Some(eff_owner),
                                workspace_cwd: target_cwd,
                                ..Default::default()
                            },
                            true,
                        ) {
                            Ok(t) => dispatched_task_id = Some(t.snapshot.task_id),
                            Err(e) => return Some(err(format!("消息已投递，但唤醒/派发失败：{e}"))),
                        }
                    }
                }
                Some(ok(json!({ "sent": true, "to": to, "wokenTaskId": dispatched_task_id, "autoFixTaskId": dispatched_task_id }).to_string()))
            }
            "ask.user" => {
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                if !matches!(
                    caller_role,
                    ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                ) {
                    return Some(err(
                        "角色边界红线：非显式 Agent（隐式/记忆 Agent）禁止调用 ask.user 直接向用户提问；请调用 ask.agent(question, options) 向派发 Ticket 的上游 Agent 提问或申请审批。"
                            .to_string(),
                    ));
                }
                // Unified Human Adjudication Gateway: Project Explicit Agents act as autonomous Managers
                // during execution/startup-diagnosis/CEO-originated work and NEVER disturb the user directly
                // for execution-phase exceptions — route unresolvable exceptions through CEO (`gp-mvp:ceo`).
                if caller_role == ha_types::ConsoleAgentRole::Explicit {
                    let originated_from_ceo = snap.creator_id.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY)
                        || snap.ticket_id.as_deref().map(|t| t.starts_with("tkt-ceo-")).unwrap_or(false);
                    let is_system_diag = snap.title.contains("[启动诊断]")
                        || snap.title.contains("[生命周期守护")
                        || snap.creator_id.as_deref() == Some("framework-monitor");
                    let has_dispatched_execution = self.has_inflight_delegations(task_id);
                    if originated_from_ceo || is_system_diag || has_dispatched_execution {
                        return Some(err(format!(
                            "执行期裁决与统一出口红线：当前任务已处于执行/启动诊断阶段（或源自 CEO），项目显式 Agent 禁止直接调用 ask.user 打扰人类。请先按最正规、合架构、安全的方式自主裁决推进；仅当确实无法在正常正规安全条件下执行时，调用 approval.escalate 或 comm.send(to=\"{}\", ...) 上报 CEO，由 CEO 统一评估并决定是否向人类寻求裁决。",
                            ha_types::DEFAULT_CEO_AGENT_KEY
                        )));
                    }
                }
                let q = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("请确认或补充信息");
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
                ) {
                    Ok(_) => Some(ok(json!({ "waiting": true, "question": q, "options": options, "multiSelect": multi_select }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ask.agent" => {
                let q = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("需要上游派发者确认或审批");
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
                match self.escalate_task_blocked_with_options(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    q,
                    &options,
                    holder,
                ) {
                    Ok(projected) => {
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
