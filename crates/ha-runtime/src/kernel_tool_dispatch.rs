use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{task_close_op, task_handoff_op, TaskCreateInput};
use ha_types::{
    default_explicit_agent_for_project, CompressedCheckpoint, FileChangeRecord, TaskSnapshot,
    TaskStage, ToolCall, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub async fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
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
            "patrol.status" => {
                let subs = self.list_patrol_subscriptions();
                let report = self.inspect_task_anomalies();
                Some(ok(json!({ "subscriptions": subs, "anomalyReport": report }).to_string()))
            }
            "patrol.subscribe" => {
                let interval_secs = call
                    .arguments
                    .get("intervalSecs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120);
                let task_ids = call
                    .arguments
                    .get("taskIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                    .unwrap_or_default();
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("监控派发子任务状态");
                let sub = self.subscribe_patrol(holder, interval_secs, task_ids, reason);
                Some(ok(json!(sub).to_string()))
            }
            "patrol.unsubscribe" => {
                let sid = call
                    .arguments
                    .get("subscriptionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let removed = self.unsubscribe_patrol(sid);
                Some(ok(json!({ "ok": removed, "subscriptionId": sid }).to_string()))
            }
            "scope.status" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(self.scope_status(holder, pid).to_string()))
            }
            "board.read" | "session.list" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(json!({ "projectId": pid, "tasks": self.list_tasks(pid) }).to_string()))
            }
            "checkpoint.search" => {
                let kw = call.arguments.get("keyword").and_then(|v| v.as_str());
                let before = call.arguments.get("before").and_then(|v| v.as_str());
                let on_date = call.arguments.get("onDate").and_then(|v| v.as_str());
                let sort_asc = call.arguments.get("sort").and_then(|v| v.as_str()) == Some("asc");
                let results = self.search_checkpoints(Some(holder), kw, before, on_date, sort_asc);
                Some(ok(json!({ "count": results.len(), "checkpoints": results }).to_string()))
            }
            "checkpoint.edit" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                let cid = call.arguments.get("checkpointId").and_then(|v| v.as_str()).unwrap_or("");
                let title = call.arguments.get("title").and_then(|v| v.as_str());
                let summary = call.arguments.get("summary").and_then(|v| v.as_str());
                let detail = call.arguments.get("detail").and_then(|v| v.as_str());
                match self.edit_checkpoint(tid, cid, title, summary, detail) {
                    Ok(t) => Some(ok(json!({ "edited": true, "taskId": t.snapshot.task_id }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "checkpoint.prune" => {
                let ids: Vec<String> = call
                    .arguments
                    .get("checkpointIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                    .unwrap_or_default();
                let kw = call.arguments.get("keyword").and_then(|v| v.as_str());
                let before = call.arguments.get("before").and_then(|v| v.as_str());
                let on_date = call.arguments.get("onDate").and_then(|v| v.as_str());
                let dry_run = call.arguments.get("dryRun").and_then(|v| v.as_bool()).unwrap_or(false);
                let res = self.prune_checkpoints(Some(holder), &ids, kw, before, on_date, dry_run);
                Some(ok(res.to_string()))
            }
            "checkpoint.read" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let layers = self.store.get_checkpoint_index_layers(tid);
                let ckpts = self
                    .get_task(tid)
                    .map(|t| t.snapshot.checkpoints)
                    .unwrap_or_default();
                Some(ok(
                    json!({ "taskId": tid, "indexLayers": layers, "checkpoints": ckpts }).to_string(),
                ))
            }
            "task.inspect" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                match self.get_task(tid) {
                    Some(t) => Some(ok(json!(t).to_string())),
                    None => Some(err(format!("unknown task: {tid}"))),
                }
            }
            "task.create" => {
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("子任务")
                    .to_string();
                let directive = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_target = call
                    .arguments
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| holder.to_string());
                let raw_role = ha_types::ConsoleAgentRole::from_agent_key(&raw_target);
                let target_pid_str = ha_types::project_id_from_agent_key(&raw_target);
                let target_proj_id = if !target_pid_str.is_empty() && !ha_types::is_global_project(target_pid_str) {
                    Some(target_pid_str.to_string())
                } else {
                    snap.project_id.clone()
                };
                let target_cwd = target_proj_id
                    .as_deref()
                    .and_then(|pid| self.find_project_cwd(pid))
                    .or_else(|| snap.workspace_cwd.clone());
                let (creator_key, to_agent) = if raw_role == ha_types::ConsoleAgentRole::Explicit && raw_target != holder {
                    let caller_label = ha_types::display_name_for_agent_key(holder);
                    self.append_chat(
                        "user",
                        &format!("[来自 {caller_label} 路由] {directive}"),
                        Some(&raw_target),
                        None,
                        &[],
                    );
                    (
                        raw_target.clone(),
                        Some(ha_types::sibling_agent_key(&raw_target, ha_types::ConsoleAgentRole::Implicit)),
                    )
                } else {
                    let eff_agent = if matches!(raw_role, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit) {
                        ha_types::sibling_agent_key(&raw_target, ha_types::ConsoleAgentRole::Implicit)
                    } else {
                        raw_target
                    };
                    (holder.to_string(), Some(eff_agent))
                };
                let depends_on = call
                    .arguments
                    .get("dependsOn")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let write_scope = call
                    .arguments
                    .get("writeScope")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                match self.create_task(
                    TaskCreateInput {
                        title,
                        directive,
                        project_id: target_proj_id,
                        parent_task_id: Some(task_id.to_string()),
                        creator_id: Some(creator_key),
                        initial_owner: to_agent.clone(),
                        agent_key: to_agent,
                        workspace_cwd: target_cwd,
                        depends_on,
                        write_scope,
                        ..Default::default()
                    },
                    true,
                ) {
                    Ok(c) => Some(ok(json!(c).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.handoff" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let to = call
                    .arguments
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
                let stage: TaskStage = call
                    .arguments
                    .get("stage")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(TaskStage::ReadyForReview);
                let reason = call.arguments.get("reason").and_then(|v| v.as_str());
                let epoch = self.get_task(tid).map(|t| t.snapshot.owner_epoch).unwrap_or(1);
                match task_handoff_op(&self.store, tid, holder, to, epoch, stage, reason, None) {
                    Ok(s) => Some(ok(json!(s).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.close" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded");
                let summary = call.arguments.get("summary").and_then(|v| v.as_str());
                match task_close_op(&self.store, tid, holder, &[], outcome, summary) {
                    Ok(s) => Some(ok(json!(s).to_string())),
                    Err(e) => Some(err(e.to_string())),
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
            "memory.commit_default" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&snap.title);
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                self.record_checkpoint_to_stream_memory(pid, task_id, &format!("mem-stream-{task_id}"), title, content);
                Some(ok(json!({ "committed": true, "projectId": pid, "layer": "stream" }).to_string()))
            }
            "memory.propose_approval" => {
                let scope_str = call
                    .arguments
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("project_memory");
                let scope = match scope_str {
                    "user_preference" => ha_types::MemoryTargetScope::UserPreference,
                    "global_memory" => ha_types::MemoryTargetScope::GlobalMemory,
                    _ => ha_types::MemoryTargetScope::ProjectMemory,
                };
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("语义与记忆待审提案");
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let conflict = call.arguments.get("conflict").and_then(|v| v.as_str());
                let full_content = if let Some(c) = conflict {
                    format!("{content}\n[冲突说明] {c}")
                } else {
                    content.to_string()
                };
                let entry = self.propose_memory_for_approval(scope, pid, Some(task_id), title, &full_content);
                Some(ok(json!({ "proposed": true, "entry": entry }).to_string()))
            }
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
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| default_explicit_agent_for_project(target_proj));
                let ticket_text = format!("[{kind}] {title} — {desc} (from {holder})");
                let added = self.add_project_board_item(&assignee, &ticket_text, true);
                self.append_chat(
                    "system",
                    &format!("收到新 Ticket [{kind}]：{title}（发起人：{holder}）\n{desc}"),
                    Some(&assignee),
                    Some(task_id),
                    &[],
                );
                Some(ok(
                    json!({ "created": added, "projectId": target_proj, "assignee": assignee, "ticket": ticket_text })
                        .to_string(),
                ))
            }
            "ticket.list" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let tickets = self.list_project_tickets(target_proj);
                Some(ok(json!({ "projectId": target_proj, "tickets": tickets }).to_string()))
            }
            "comm.send" => {
                let to = call
                    .arguments
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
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
                let auto_fix = call
                    .arguments
                    .get("autoFix")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.append_chat(
                    "system",
                    &format!("[来自 {holder} · {subject}] {body}"),
                    Some(to),
                    Some(task_id),
                    &[],
                );
                let mut dispatched_task_id = None;
                if auto_fix {
                    let target_proj = to.split(':').next().map(ToString::to_string);
                    let target_cwd = target_proj
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid));
                    if let Ok(fix_task) = self.create_task(
                        TaskCreateInput {
                            title: format!("语义偏离自动修复：{subject}"),
                            directive: format!("记忆审计发现代码与语义/Ontology 不一致，请立即核查并修复：\n{body}"),
                            project_id: target_proj,
                            parent_task_id: Some(task_id.to_string()),
                            creator_id: Some(holder.to_string()),
                            initial_owner: Some(to.to_string()),
                            agent_key: Some(to.to_string()),
                            workspace_cwd: target_cwd,
                            ..Default::default()
                        },
                        true,
                    ) {
                        dispatched_task_id = Some(fix_task.snapshot.task_id);
                    }
                }
                Some(ok(json!({ "sent": true, "to": to, "autoFixTaskId": dispatched_task_id }).to_string()))
            }
            "plan.update" => {
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let steps_val = call
                    .arguments
                    .get("steps")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let parsed: Vec<ha_types::PlanStep> = steps_val
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .enumerate()
                            .filter_map(|(i, item)| {
                                let title = item.get("title")?.as_str()?.to_string();
                                let id = item
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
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
                match self.update_task_plan_steps(target_tid, parsed) {
                    Ok(t) => Some(ok(json!({ "ok": true, "planSteps": t.snapshot.plan_steps }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ask.user" => {
                let q = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("请补充信息");
                let _ = self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    q,
                    holder,
                );
                Some(ok(json!({ "waiting": true, "question": q }).to_string()))
            }
            "turn.end" => {
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded")
                    .to_string();
                let summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("已完成")
                    .to_string();
                let user_summary = call
                    .arguments
                    .get("userSummary")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&summary)
                    .to_string();
                let ckpt_title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .or(Some(summary.as_str()));
                if let (Some(pid), Some(auto_name)) = (
                    snap.project_id.as_deref(),
                    ha_operators::intake_op::derive_auto_project_name(ckpt_title, None, &snap.title),
                ) {
                    self.auto_rename_project_if_unlocked(pid, &auto_name);
                }
                let should_rollback = call
                    .arguments
                    .get("shouldRollback")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if should_rollback {
                    let mut rb = std::collections::BTreeMap::new();
                    rb.insert(
                        "checkpointId".into(),
                        serde_json::Value::String(format!(
                            "rb-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        )),
                    );
                    if let Some(parent_cid) = call
                        .arguments
                        .get("rollbackToCheckpointId")
                        .and_then(|v| v.as_str())
                        .or_else(|| snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()))
                    {
                        rb.insert(
                            "parentCheckpointId".into(),
                            serde_json::Value::String(parent_cid.to_string()),
                        );
                    }
                    rb.insert(
                        "reason".into(),
                        serde_json::Value::String(
                            call.arguments
                                .get("rollbackReason")
                                .and_then(|v| v.as_str())
                                .unwrap_or("探索回退")
                                .to_string(),
                        ),
                    );
                    if let Some(p) = call.arguments.get("purpose").and_then(|v| v.as_str()) {
                        rb.insert("purpose".into(), serde_json::Value::String(p.to_string()));
                    }
                    rb.insert("summary".into(), serde_json::Value::String(summary.clone()));
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "checkpoint.rollback", rb);
                } else {
                    let _ = commit_checkpoint(
                        &self.store,
                        task_id,
                        CommitCheckpointInput {
                            outcome: outcome.clone(),
                            summary: summary.clone(),
                            turn_count: snap.turn_count + 1,
                            compressed: Some(CompressedCheckpoint {
                                summary: summary.clone(),
                                purpose: call
                                    .arguments
                                    .get("purpose")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                process: call
                                    .arguments
                                    .get("process")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                result: call
                                    .arguments
                                    .get("result")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: turn_file_changes.to_vec(),
                            }),
                            recovery_state: None,
                        },
                    );
                    let _ = self.store.ensure_hierarchical_checkpoint_index(
                        task_id,
                        0,
                        self.config.context_window_tokens,
                    );
                    // Return ownership back to creator (stage -> ReadyForReview) when executor finishes
                    if outcome == "succeeded" {
                        if let Some(creator) = snap.creator_id.as_deref() {
                            if creator != holder {
                                let cur_epoch = self
                                    .store
                                    .rebuild_task_snapshot(task_id)
                                    .map(|s| s.owner_epoch)
                                    .unwrap_or(snap.owner_epoch);
                                if let Ok(handed) = ha_operators::task_ops::task_handoff_op(
                                    &self.store,
                                    task_id,
                                    holder,
                                    creator,
                                    cur_epoch,
                                    TaskStage::ReadyForReview,
                                    Some("execution_completed_return_to_creator"),
                                    Some(&user_summary),
                                ) {
                                    self.state
                                        .write()
                                        .unwrap()
                                        .tasks
                                        .insert(task_id.to_string(), handed);
                                }
                            }
                        }
                    }
                }
                if !user_summary.trim().is_empty() {
                    self.append_chat("assistant", &user_summary, Some(holder), Some(task_id), &[]);
                    if let Some(creator) = snap.creator_id.as_deref() {
                        if creator != holder {
                            self.append_chat("assistant", &user_summary, Some(creator), Some(task_id), &[]);
                        }
                    }
                }
                let returned_to = if !should_rollback && outcome == "succeeded" {
                    snap.creator_id.as_deref().filter(|c| *c != holder)
                } else {
                    None
                };
                Some(ok(
                    json!({
                        "committed": true,
                        "outcome": outcome,
                        "returnedToCreator": returned_to,
                    })
                    .to_string(),
                ))
            }
            _ => None,
        }
    }
}
