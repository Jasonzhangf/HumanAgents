use crate::KernelRuntime;
use ha_config::{default_allowed_tools, role_system_prompt};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry_cancelable, RetryError};
use ha_operators::task_ops::{task_acquire_lease_op, task_close_op};
use ha_operators::tool_ops::{core_tool_definitions, run_tool_operator_with_cancel, ToolContext};
use ha_types::{
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, MessageRole, ModelEvent,
    ModelMessage, ModelRequest, ModelUsage, ToolCall, ToolDefinition, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

struct RunGuard {
    rt: Arc<KernelRuntime>,
    task_id: String,
    run_id: String,
    done_tx: watch::Sender<bool>,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        {
            let mut st = self.rt.write_state();
            if st
                .active_runs
                .get(&self.task_id)
                .map(|r| r.run_id == self.run_id)
                .unwrap_or(false)
            {
                st.active_runs.remove(&self.task_id);
            }
        }
        let _ = self.done_tx.send(true);
        if tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(&self.rt);
            tokio::spawn(async move {
                rt.drain_queue();
            });
        }
    }
}

impl KernelRuntime {
    pub(crate) async fn run_task_guarded(
        self: &Arc<Self>,
        task_id: &str,
        run_id: &str,
        abort_rx: watch::Receiver<bool>,
        done_tx: watch::Sender<bool>,
    ) {
        let _guard = RunGuard {
            rt: Arc::clone(self),
            task_id: task_id.to_string(),
            run_id: run_id.to_string(),
            done_tx,
        };
        self.run_task(task_id, abort_rx).await;
    }

    pub(crate) async fn run_task(
        self: &Arc<Self>,
        task_id: &str,
        abort_rx: watch::Receiver<bool>,
    ) {
        let snap = match self.read_state().tasks.get(task_id).cloned() {
            Some(s) => s,
            None => return,
        };

        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.into());
        match task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false) {
            Ok(leased) => {
                self.write_state().tasks.insert(task_id.to_string(), leased);
            }
            Err(ha_types::KernelError::CasConflict { .. }) => {
                // Another owner already advanced owner_epoch; abort this stale run.
                return;
            }
            Err(_) => {}
        }
        let _ = self.append_and_apply(task_id, "task.started", {
            let mut m = BTreeMap::new();
            m.insert("holder".into(), Value::String(holder.clone()));
            m
        });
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
            let role = ConsoleAgentRole::from_agent_key(&holder);
            let allowed = default_allowed_tools(role);
            let tools: Vec<ToolDefinition> = core_tool_definitions()
                .into_iter()
                .filter(|t| allowed.contains(&t.name.as_str()))
                .collect();

            let mem_ctx = self.build_memory_context_prompt(snap.project_id.as_deref());
            let sys_prompt =
                ha_operators::context_op::assemble_turn_system_prompt(&role_system_prompt(role), &mem_ctx, &snap);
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
            let debug_trace_enabled =
                std::env::var("HA_DEBUG_TRACE").ok().as_deref() == Some("1");
            let debug_path = self.agent_debug_trace_path(&holder);
            let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
            let mut turn_step = 0usize;

            loop {
                if *abort_rx.borrow() {
                    break;
                }
                turn_step += 1;

                let est_tokens: usize = messages.iter().map(|m| m.content.len() / 4).sum();
                if est_tokens * 10 >= self.config.context_window_tokens * 8 {
                    let _ = self.store.ensure_hierarchical_checkpoint_index(
                        task_id,
                        est_tokens,
                        self.config.context_window_tokens,
                    );
                }

                let req = Arc::new(ModelRequest {
                    endpoint: endpoint.clone(),
                    messages: messages.clone(),
                    tools: tools.clone(),
                    stream: true,
                    cache_key: cache_key.clone(),
                });
                let client = self.client.clone();
                let res = run_with_retry_cancelable(
                    10,
                    500,
                    Some(abort_rx.clone()),
                    |_| {
                        let c = client.clone();
                        let r = Arc::clone(&req);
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
                        let _ = self.append_and_apply(task_id, "task.retry", rm);
                    },
                )
                .await;

                match res {
                    Ok((text, tool_calls, usage)) => {
                        if debug_trace_enabled {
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
                                json!({ "messageCount": messages.len(), "toolCount": tools.len() }),
                            );
                            dbg_data.insert(
                                "response".into(),
                                json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit }),
                            );
                            let _ = self.store.append(&debug_path, "debug.exchange", dbg_data);
                        }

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
                        let live_sandbox = {
                            let st = self.read_state();
                            let mut sb = self.config.sandbox.clone();
                            sb.mode = st.sandbox_mode;
                            sb.extra_allowed_paths = st.extra_allowed_paths.clone();
                            sb
                        };
                        let tctx = ToolContext {
                            task_id,
                            agent_key: snap.agent_key.as_deref(),
                            workspace_root: &ws_root,
                            logs_root: Some(&self.config.logs_root),
                            sandbox: &live_sandbox,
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
                                let res = run_tool_operator_with_cancel(
                                    &tctx,
                                    call,
                                    Some(abort_rx.clone()),
                                    None,
                                )
                                .await;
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
                        if err.code == "task.aborted" {
                            break;
                        }
                        let mut m = BTreeMap::new();
                        m.insert("code".into(), Value::String(err.code.clone()));
                        m.insert("message".into(), Value::String(err.message.clone()));
                        m.insert("retryable".into(), Value::Bool(err.retryable));
                        let _ = self.append_and_apply(task_id, "task.error", m);

                        let fail_summary = format!("执行失败 ({}): {}", err.code, err.message);
                        let _ = commit_checkpoint(
                            &self.store,
                            task_id,
                            CommitCheckpointInput {
                                outcome: "failed".into(),
                                summary: fail_summary.clone(),
                                turn_count: snap.turn_count + turn_step as u64,
                                compressed: Some(CompressedCheckpoint {
                                    summary: fail_summary.clone(),
                                    purpose: Some(snap.title.clone()),
                                    process: Some("模型调用重试耗尽或不可恢复错误".into()),
                                    result: Some(fail_summary.clone()),
                                    key_facts: Vec::new(),
                                    artifacts: Vec::new(),
                                    file_changes: turn_file_changes.clone(),
                                }),
                                recovery_state: None,
                            },
                        );
                        let origin = self.resolve_origin_initiator(&snap);
                        self.append_chat(
                            "system",
                            &format!("任务「{}」({task_id}) 执行失败，已收拢并等待处理：{fail_summary}", snap.title),
                            Some(&origin),
                            Some(task_id),
                            &[],
                        );
                        break;
                    }
                }
            }
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
        }
        // Memory Agent post-task scan: record Layer 1 stream memory + queue pending approval candidate
        let _ = self.scan_completed_task_for_memory(task_id);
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
