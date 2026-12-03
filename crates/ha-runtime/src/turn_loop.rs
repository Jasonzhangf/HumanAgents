use crate::KernelRuntime;
use ha_config::{default_allowed_tools, role_system_prompt};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{
    task_acquire_lease_op, task_close_op, task_handoff_op, TaskCreateInput,
};
use ha_operators::tool_ops::{core_tool_definitions, run_tool_operator, ToolContext};
use ha_types::{
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, MessageRole, ModelEvent,
    ModelMessage, ModelRequest, ModelUsage, TaskSnapshot, TaskStage, ToolCall, ToolDefinition,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

impl KernelRuntime {
    pub(crate) async fn run_task(self: &Arc<Self>, task_id: &str) {
        let (abort_tx, abort_rx) = watch::channel(false);
        let snap = {
            let mut st = self.state.write().unwrap();
            st.abort_txs.insert(task_id.to_string(), abort_tx);
            match st.tasks.get(task_id).cloned() {
                Some(s) => s,
                None => return,
            }
        };

        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| "gp-mvp:ceo".into());
        if let Ok(leased) =
            task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false)
        {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), leased);
        }
        let _ = self.store.append(&self.store.journal_path(task_id), "task.started", {
            let mut m = BTreeMap::new();
            m.insert("holder".into(), Value::String(holder.clone()));
            m
        });
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update("task.started", json!({ "taskId": task_id }));

        let _ = self.store.ensure_hierarchical_checkpoint_index(
            task_id,
            0,
            self.config.context_window_tokens,
        );

        let ws_root = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        if self.config.provider_mode == "fake" {
            if snap.directive.contains("[block]") {
                let _ = self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Permission,
                    "需要权限审批：执行受限操作需上级或发起人批准",
                    &holder,
                );
            } else if snap.directive.contains("[ask]") {
                let _ = self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    "请确认输出格式",
                    &holder,
                );
            } else {
                if snap.directive.contains("[retry]") {
                    for attempt in 1..=2u64 {
                        let mut rm = BTreeMap::new();
                        rm.insert("attempt".into(), Value::from(attempt));
                        rm.insert("delayMs".into(), Value::from(10u64));
                        rm.insert("error".into(), Value::String("transient 429".into()));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.retry", rm);
                    }
                }
                let summary = format!("已完成指令：{}", snap.directive);
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "succeeded".into(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count + 1,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(snap.title.clone()),
                            process: Some(if snap.directive.contains("[retry]") {
                                "已自动退避重试 2 次并完成".into()
                            } else {
                                "rust-fake-provider".into()
                            }),
                            result: Some(summary.clone()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: Vec::new(),
                        }),
                        recovery_state: None,
                    },
                );
                let _ = task_close_op(&self.store, task_id, "admin", &[], "succeeded", Some(&summary));
            }
        } else {
            let role = if holder.ends_with(":ceo") {
                ConsoleAgentRole::Ceo
            } else if holder.ends_with(":explicit") {
                ConsoleAgentRole::Explicit
            } else if holder.ends_with(":memory") {
                ConsoleAgentRole::Memory
            } else {
                ConsoleAgentRole::Implicit
            };
            let allowed = default_allowed_tools(role);
            let tools: Vec<ToolDefinition> = core_tool_definitions()
                .into_iter()
                .filter(|t| allowed.contains(&t.name.as_str()))
                .collect();

            let mem_ctx = self.build_memory_context_prompt(snap.project_id.as_deref());
            let ckpt_ctx = self.build_task_checkpoints_context(&snap);
            let mut sys_parts = vec![role_system_prompt(role)];
            if !mem_ctx.is_empty() {
                sys_parts.push(mem_ctx);
            }
            if !ckpt_ctx.is_empty() {
                sys_parts.push(ckpt_ctx);
            }
            let sys_prompt = sys_parts.join("\n\n");
            let mut messages = vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: sys_prompt,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: snap.directive.clone(),
                    images: snap.images.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ];

            let endpoint = snap
                .provider_id
                .as_deref()
                .and_then(|pid| self.config.providers.get(pid))
                .cloned()
                .unwrap_or_else(|| self.config.default_endpoint.clone());

            let cache_key = Some(format!("ha-task-{task_id}"));
            let debug_path = self.agent_debug_trace_path(&holder);
            let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();

            loop {
                if *abort_rx.borrow() {
                    break;
                }
                let req = ModelRequest {
                    endpoint: endpoint.clone(),
                    messages: messages.clone(),
                    tools: tools.clone(),
                    stream: true,
                    cache_key: cache_key.clone(),
                };
                let client = self.client.clone();
                let res = run_with_retry(
                    10,
                    500,
                    |_| {
                        let c = client.clone();
                        let r = req.clone();
                        async move {
                            let mut text = String::new();
                            let mut calls: Vec<ToolCall> = Vec::new();
                            let mut usage: Option<ModelUsage> = None;
                            let mut err_opt: Option<RetryError> = None;
                            invoke_model_codec(&c, &r, |evt| match evt {
                                ModelEvent::Completed {
                                    text: t,
                                    tool_calls,
                                    usage: u,
                                } => {
                                    text = t;
                                    calls = tool_calls;
                                    usage = u;
                                }
                                ModelEvent::Error {
                                    code,
                                    message,
                                    retryable,
                                } => {
                                    err_opt = Some(RetryError {
                                        code,
                                        message,
                                        retryable,
                                    });
                                }
                                _ => {}
                            })
                            .await;
                            if let Some(e) = err_opt {
                                Err(e)
                            } else {
                                Ok((text, calls, usage))
                            }
                        }
                    },
                    |attempt, delay_ms, err| {
                        let mut rm = BTreeMap::new();
                        rm.insert("attempt".into(), Value::from(attempt as u64));
                        rm.insert("delayMs".into(), Value::from(delay_ms));
                        rm.insert("error".into(), Value::String(err.message.clone()));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.retry", rm);
                    },
                )
                .await;

                match res {
                    Ok((text, tool_calls, usage)) => {
                        let req_id = format!(
                            "req-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        );
                        let cache_hit = usage.as_ref().and_then(|u| {
                            match (u.input_tokens, u.cached_input_tokens) {
                                (Some(i), Some(c)) if i > 0 => {
                                    Some(((c as f64 / i as f64) * 1000.0).round() / 10.0)
                                }
                                _ => None,
                            }
                        });
                        let mut dbg_data = BTreeMap::new();
                        dbg_data.insert("requestId".into(), Value::String(req_id));
                        dbg_data.insert("taskId".into(), Value::String(task_id.to_string()));
                        dbg_data.insert("agentKey".into(), Value::String(holder.clone()));
                        dbg_data.insert("phase".into(), Value::String("execution".into()));
                        dbg_data.insert("model".into(), Value::String(endpoint.model.clone()));
                        dbg_data.insert(
                            "request".into(),
                            json!({ "messages": messages, "tools": tools }),
                        );
                        dbg_data.insert(
                            "response".into(),
                            json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit }),
                        );
                        let _ = self.store.append(&debug_path, "debug.exchange", dbg_data);

                        if !text.is_empty() {
                            let mut tm = BTreeMap::new();
                            tm.insert("text".into(), Value::String(text.clone()));
                            let _ = self
                                .store
                                .append(&self.store.journal_path(task_id), "model.text", tm);
                        }

                        messages.push(ModelMessage {
                            role: MessageRole::Assistant,
                            content: text.clone(),
                            images: Vec::new(),
                            tool_calls: tool_calls.clone(),
                            tool_call_id: None,
                        });
                        if tool_calls.is_empty() {
                            let summary: String = text.chars().take(240).collect();
                            let _ = commit_checkpoint(
                                &self.store,
                                task_id,
                                CommitCheckpointInput {
                                    outcome: "succeeded".into(),
                                    summary: summary.clone(),
                                    turn_count: snap.turn_count + 1,
                                    compressed: Some(CompressedCheckpoint {
                                        summary: summary.clone(),
                                        purpose: Some(snap.title.clone()),
                                        process: Some("rust-execution".into()),
                                        result: Some(text.clone()),
                                        key_facts: Vec::new(),
                                        artifacts: Vec::new(),
                                        file_changes: turn_file_changes.clone(),
                                    }),
                                    recovery_state: None,
                                },
                            );
                            if !text.trim().is_empty() {
                                self.append_chat("assistant", &text, Some(&holder), Some(task_id), &[]);
                            }
                            break;
                        }
                        let tctx = ToolContext {
                            task_id,
                            agent_key: snap.agent_key.as_deref(),
                            workspace_root: &ws_root,
                            logs_root: Some(&self.config.logs_root),
                            sandbox: &self.config.sandbox,
                        };
                        let mut turn_ended = false;
                        for call in &tool_calls {
                            if *abort_rx.borrow() {
                                break;
                            }
                            let mut cm = BTreeMap::new();
                            cm.insert("callId".into(), Value::String(call.call_id.clone()));
                            cm.insert("name".into(), Value::String(call.name.clone()));
                            cm.insert("arguments".into(), json!(call.arguments));
                            let _ = self
                                .store
                                .append(&self.store.journal_path(task_id), "tool.call", cm);

                            let tr = if let Some(kernel_tr) = self.handle_kernel_tool(
                                task_id,
                                &snap,
                                &holder,
                                call,
                                &turn_file_changes,
                            ).await {
                                if matches!(call.name.as_str(), "turn.end" | "ask.user" | "permission.request") {
                                    turn_ended = true;
                                }
                                kernel_tr
                            } else {
                                let res = run_tool_operator(&tctx, call).await;
                                if let Some(fc) =
                                    res.semantic.as_ref().and_then(|s| s.file_change.clone())
                                {
                                    turn_file_changes.push(fc);
                                }
                                if !res.ok && is_permission_block_error(&res.output) {
                                    let _ = self.escalate_task_blocked(
                                        task_id,
                                        ha_types::ApprovalKind::Permission,
                                        &format!("工具 {} 权限受阻：{}", call.name, res.output.chars().take(240).collect::<String>()),
                                        &holder,
                                    );
                                    turn_ended = true;
                                }
                                res
                            };

                            let mut rm = BTreeMap::new();
                            rm.insert("callId".into(), Value::String(tr.call_id.clone()));
                            rm.insert("name".into(), Value::String(tr.name.clone()));
                            rm.insert("ok".into(), Value::Bool(tr.ok));
                            rm.insert("output".into(), Value::String(tr.output.clone()));
                            let _ = self.store.append(
                                &self.store.journal_path(task_id),
                                "tool.result",
                                rm.clone(),
                            );
                            let _ = self.store.append(
                                &self.store.trace_path(task_id),
                                "tool.completed",
                                rm,
                            );
                            self.broadcast_update(
                                "tool.completed",
                                json!({ "taskId": task_id, "name": tr.name }),
                            );

                            messages.push(ModelMessage {
                                role: MessageRole::Tool,
                                content: tr.output,
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: Some(call.call_id.clone()),
                            });
                            if turn_ended {
                                break;
                            }
                        }
                        if turn_ended {
                            break;
                        }
                    }
                    Err(err) => {
                        let mut m = BTreeMap::new();
                        m.insert("code".into(), Value::String(err.code));
                        m.insert("message".into(), Value::String(err.message));
                        m.insert("retryable".into(), Value::Bool(err.retryable));
                        let _ = self
                            .store
                            .append(&self.store.journal_path(task_id), "task.error", m);
                        break;
                    }
                }
            }
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), rebuilt);
        }
        // Memory Agent post-task scan: record Layer 1 stream memory + queue pending approval candidate
        let _ = self.scan_completed_task_for_memory(task_id);
        {
            let mut st = self.state.write().unwrap();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    pub fn agent_debug_trace_path(&self, agent_key: &str) -> PathBuf {
        let safe: String = agent_key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.config
            .data_root
            .join("debug")
            .join(format!("{safe}.trace.jsonl"))
    }

    async fn handle_kernel_tool(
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
                let to_agent = call
                    .arguments
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .or_else(|| Some(holder.to_string()));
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
                        project_id: snap.project_id.clone(),
                        parent_task_id: Some(task_id.to_string()),
                        creator_id: Some(holder.to_string()),
                        initial_owner: to_agent.clone(),
                        agent_key: to_agent,
                        workspace_cwd: snap.workspace_cwd.clone(),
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
                    .unwrap_or("gp-mvp:ceo");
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
                    .unwrap_or("gp-mvp");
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
                    .unwrap_or("gp-mvp");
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
                    .unwrap_or_else(|| {
                        if target_proj == "gp-mvp" {
                            "gp-mvp:ceo".to_string()
                        } else {
                            format!("{target_proj}:explicit")
                        }
                    });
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
                    .unwrap_or("gp-mvp");
                let tickets = self.list_project_tickets(target_proj);
                Some(ok(json!({ "projectId": target_proj, "tickets": tickets }).to_string()))
            }
            "comm.send" => {
                let to = call
                    .arguments
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("gp-mvp:ceo");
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
                if !user_summary.trim().is_empty() {
                    self.append_chat("assistant", &user_summary, Some(holder), Some(task_id), &[]);
                }
                Some(ok(
                    json!({ "committed": true, "outcome": outcome }).to_string(),
                ))
            }
            _ => None,
        }
    }
}

fn is_permission_block_error(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("permission denied")
        || lower.contains("outside workspace")
        || lower.contains("not allowed")
        || lower.contains("requires approval")
        || output.contains("权限")
        || output.contains("需要授权")
        || output.contains("拒绝访问")
}
