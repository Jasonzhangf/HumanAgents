use crate::KernelRuntime;
use ha_types::{TaskSnapshot, ToolCall, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub(super) async fn handle_ticket_bug_tool(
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
            "ticket.create" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let kind = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("bug");
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未命名 Ticket");
                let desc = call
                    .arguments
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let assignee = call
                    .arguments
                    .get("assigneeAgentKey")
                    .and_then(|v| v.as_str());
                let bug_ids: Vec<String> = call
                    .arguments
                    .get("bugIds")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                for bid in &bug_ids {
                    if self.get_bug(bid).is_none() {
                        return Some(err(format!(
                            "未知的 Bug/Feature ID：{bid}。请先调用 bug.search 核查或 bug.create 建单后再传入 bugIds。"
                        )));
                    }
                }
                let effective_desc = desc.to_string();
                let caller_proj_for_tkt = ha_types::project_id_from_agent_key(holder);
                let is_cross_proj_tkt = !target_proj.is_empty()
                    && ha_types::canonical_project_id(target_proj) != caller_proj_for_tkt;
                let parent_tkt_for_remote = if is_cross_proj_tkt
                    && ha_types::ConsoleAgentRole::from_agent_key(holder)
                        != ha_types::ConsoleAgentRole::Ceo
                {
                    None
                } else {
                    snap.ticket_id.as_deref()
                };
                if let Some((remote_dev_id, remote_dev_name)) = self.remote_machine_for_project(target_proj) {
                    let bug_ctx = self.format_bugs_context_for_ticket(&bug_ids);
                    let local_origin_tkt = self
                        .mint_dispatch_ticket_with_bugs(
                            target_proj,
                            parent_tkt_for_remote,
                            title,
                            &effective_desc,
                            holder,
                            Some(task_id),
                            assignee.unwrap_or(&format!("remote:{remote_dev_id}")),
                            None,
                            &bug_ids,
                        )
                        .ok()
                        .map(|t| t.ticket_id);
                    let (ws_id, ws_name, ws_cwd, proj_name) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.workspaces
                            .workspaces
                            .iter()
                            .find_map(|w| {
                                w.projects.iter().find(|p| p.id == target_proj).map(|p| {
                                    (
                                        Some(w.id.clone()),
                                        Some(w.name.clone()),
                                        Some(w.cwd.clone()),
                                        Some(p.name.clone()),
                                    )
                                })
                            })
                            .unwrap_or((None, None, None, None))
                    };
                    let payload = json!({
                        "projectId": target_proj,
                        "workspaceId": ws_id,
                        "workspaceName": ws_name,
                        "workspaceCwd": ws_cwd,
                        "projectName": proj_name,
                        "kind": kind,
                        "title": title,
                        "description": effective_desc,
                        "bugIds": bug_ids,
                        "bugContext": bug_ctx,
                        "assigneeAgentKey": assignee,
                        "fromAgentKey": holder,
                        "fromTaskId": task_id,
                        "originTicketId": local_origin_tkt,
                    });
                    return match self
                        .send_remote_envelope(&remote_dev_id, "ticket.create", payload, "durable_queue")
                        .await
                    {
                        Ok(res) => Some(ok(json!({
                            "created": res.ok,
                            "remote": true,
                            "originTicketId": local_origin_tkt,
                            "targetMachineId": remote_dev_id,
                            "targetMachineName": remote_dev_name,
                            "delivery": res,
                            "nextActionHint": "跨机器 Ticket 已派发，目标节点完成回传后框架会自动唤醒你。如当前无其他立即可处理事项，建议调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地轮询等待。",
                        })
                        .to_string())),
                        Err(e) => Some(err(format!(
                            "跨机器 Ticket 投递到 {remote_dev_id} 失败：{e}"
                        ))),
                    };
                }
                match self.create_structured_ticket_with_bugs(
                    target_proj,
                    kind,
                    title,
                    &effective_desc,
                    assignee,
                    holder,
                    Some(task_id),
                    &bug_ids,
                ) {
                    Ok(rec) => Some(ok(json!({
                        "created": true,
                        "ticket": rec,
                        "nextActionHint": "Ticket 已派发给目标项目，下游回传 summary 或需裁决时框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地 sleep 轮询等待。"
                    }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "bug.search" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(snap.project_id.as_deref());
                let query = call
                    .arguments
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let kind = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .map(ha_types::BugKind::parse_loose);
                let include_closed = call
                    .arguments
                    .get("includeClosed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let bugs = self.search_bugs(target_proj, query, kind, include_closed);
                Some(ok(json!({
                    "projectId": target_proj,
                    "query": query,
                    "includeClosed": include_closed,
                    "count": bugs.len(),
                    "bugs": bugs,
                })
                .to_string()))
            }
            "bug.create" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(snap.project_id.as_deref());
                let kind_raw = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("bug");
                let kind = ha_types::BugKind::parse_loose(kind_raw);
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let description = call
                    .arguments
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let raw_severity = call.arguments.get("severity").and_then(|v| v.as_str());
                let norm_severity = ha_types::normalize_bug_severity(raw_severity);
                let is_blocking_bug = ha_types::is_blocking_bug_severity(Some(&norm_severity));
                let source = call.arguments.get("source").and_then(|v| v.as_str());
                let tags: Vec<String> = call
                    .arguments
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let evidence: Vec<String> = call
                    .arguments
                    .get("evidence")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                match self.create_bug(
                    target_proj,
                    kind,
                    title,
                    description,
                    Some(&norm_severity),
                    source,
                    tags,
                    evidence,
                    holder,
                ) {
                    Ok(rec) => {
                        let hint = if is_blocking_bug {
                            "该 Bug 为 P0/P1 阻断级，已入账。仅当其直接阻断当前主线交付时才处理或上报裁决。"
                        } else {
                            "该 Bug 为非 P0/P1（不阻断主线），已入账留痕；请立即继续当前主线任务，严禁为该旁支 Bug 中断主线或另开修复子任务。"
                        };
                        Some(ok(json!({
                            "created": true,
                            "severity": norm_severity,
                            "blocking": is_blocking_bug,
                            "bug": rec,
                            "nextActionHint": hint,
                        })
                        .to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "bug.reopen" => {
                let bug_id = call
                    .arguments
                    .get("bugId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let evidence = call.arguments.get("evidence").and_then(|v| v.as_str());
                let source = call.arguments.get("source").and_then(|v| v.as_str());
                match self.reopen_bug(bug_id, reason, evidence, source, holder) {
                    Ok(rec) => Some(ok(json!({ "reopened": true, "bug": rec }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "bug.update" => {
                let bug_id = call
                    .arguments
                    .get("bugId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let status = call
                    .arguments
                    .get("status")
                    .and_then(|v| v.as_str())
                    .and_then(ha_types::BugStatus::parse_loose);
                let note = call.arguments.get("note").and_then(|v| v.as_str());
                let evidence = call.arguments.get("evidence").and_then(|v| v.as_str());
                let resolution = call.arguments.get("resolution").and_then(|v| v.as_str());
                let linked_ticket = call
                    .arguments
                    .get("linkedTicketId")
                    .and_then(|v| v.as_str());
                match self.update_bug(
                    bug_id,
                    status,
                    note,
                    evidence,
                    resolution,
                    linked_ticket,
                    holder,
                ) {
                    Ok(rec) => Some(ok(json!({ "updated": true, "bug": rec }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ticket.list" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                let structured = self.list_structured_tickets(target_proj);
                let legacy = target_proj
                    .map(|p| self.list_project_tickets(p))
                    .unwrap_or_default();
                Some(ok(
                    json!({ "projectId": target_proj, "tickets": structured, "boardTickets": legacy })
                        .to_string(),
                ))
            }
            "ticket.update" => {
                let tid = call
                    .arguments
                    .get("ticketId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let status = call
                    .arguments
                    .get("status")
                    .and_then(|v| serde_json::from_value::<ha_types::TicketStatus>(v.clone()).ok());
                let linked = call.arguments.get("linkedTaskId").and_then(|v| v.as_str());
                let note = call.arguments.get("note").and_then(|v| v.as_str());
                match self.update_structured_ticket(tid, holder, status, linked, note) {
                    Ok(rec) => Some(ok(json!({ "updated": true, "ticket": rec }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ticket.resolve" | "ticket.reject" => {
                let rejected = call.name == "ticket.reject";
                let tid = call
                    .arguments
                    .get("ticketId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let res_text = call
                    .arguments
                    .get("summary")
                    .or_else(|| {
                        call.arguments
                            .get(if rejected { "reason" } else { "resolution" })
                    })
                    .or_else(|| call.arguments.get("resolution"))
                    .or_else(|| call.arguments.get("reason"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if res_text.is_empty() {
                    return Some(err(
                        "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。"
                            .to_string(),
                    ));
                }
                let mut ticket_review_receipt_id: Option<String> = None;
                if !rejected {
                    let linked_tid = self
                        .list_structured_tickets(None)
                        .into_iter()
                        .find(|t| t.ticket_id == tid)
                        .and_then(|t| t.linked_task_id);
                    let check_tid = linked_tid.as_deref().unwrap_or(task_id);
                    match self.check_review_receipt_gate(check_tid) {
                        Ok(Some(rec)) => {
                            ticket_review_receipt_id = Some(rec.receipt_id);
                        }
                        Ok(None) => {}
                        Err(msg) => return Some(err(msg)),
                    }
                }
                match self.resolve_or_reject_ticket(tid, holder, rejected, res_text) {
                    Ok(rec) => {
                        self.record_dispatch_event(
                            rec.linked_task_id.as_deref().unwrap_or(task_id),
                            None,
                            Some(&rec.ticket_id),
                            holder,
                            Some(&rec.from_agent_key),
                            None,
                            None,
                            if rejected { "ticket.reject" } else { "ticket.resolve" },
                            if rejected { "rejected" } else { "resolved" },
                            ticket_review_receipt_id.as_deref(),
                            Some(res_text),
                        );
                        Some(ok(json!({
                            "ok": true,
                            "ticket": rec,
                            "reviewReceiptId": ticket_review_receipt_id,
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
