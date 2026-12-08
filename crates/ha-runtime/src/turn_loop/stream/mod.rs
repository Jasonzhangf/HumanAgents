//! Owns live-turn context setup, provider selection, streaming, and failure coordination.
//! `run_live_turn` composes `backend_dispatch` and `http_sse` for backend execution.
//! Returns turn context to the parent loop; protocol decoding stays in `ha-operators`
//! and task finalization stays in the parent turn lifecycle.
use super::*;

mod backend_dispatch;
mod http_sse;

impl KernelRuntime {
    /// Single model execution gateway for non-streaming / auxiliary model calls (`BUG-0021`:
    /// intake routing, mid-turn context compaction, provider health probes).
    /// Enforces startup inference gate, unified retry, and provider health accounting at one exit.
    pub async fn invoke_model_single_turn(
        &self,
        req: &ModelRequest,
        max_retries: usize,
        _purpose: &str,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        if self.get_startup_inference_gate().paused {
            return Err(RetryError {
                code: "startup_gate_paused".into(),
                message: "启动风暴保护门禁已暂停推理".into(),
                retryable: false,
            });
        }
        let client = self.client.clone();
        let t0 = std::time::Instant::now();
        let res = run_with_retry(
            max_retries,
            2_000,
            |_| {
                let c = client.clone();
                let r = req.clone();
                async move {
                    let mut raw_text = String::new();
                    let mut usage: Option<ModelUsage> = None;
                    let mut err_opt: Option<RetryError> = None;
                    invoke_model_codec(&c, &r, |evt| match evt {
                        ModelEvent::Completed { text: t, usage: u, .. } => {
                            raw_text = t;
                            usage = u;
                        }
                        ModelEvent::Error { code, message, retryable } => {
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
                        Ok((raw_text, usage))
                    }
                }
            },
            |_, _, _| {},
        )
        .await;
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let provider_id = self.config.default_provider_id.clone().unwrap_or_default();
        if !provider_id.is_empty() {
            match &res {
                Ok(_) => {
                    let _ = self.record_provider_outcome(
                        &provider_id,
                        true,
                        elapsed_ms,
                        Some(&req.endpoint.model),
                        None,
                    );
                }
                Err(e) => {
                    let _ = self.record_provider_outcome(
                        &provider_id,
                        false,
                        elapsed_ms,
                        Some(&req.endpoint.model),
                        Some(&e.message),
                    );
                }
            }
        }
        res
    }

    pub(in crate::turn_loop) async fn run_live_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        ws_root: &PathBuf,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<crate::LiveTurnContext, ()> {
        let role = ConsoleAgentRole::from_agent_key(&holder);
        let is_design_agent = holder.starts_with("design:");
        let is_design_author = is_design_agent && !snap.write_scope.is_empty();
        let allowed: &[&str] = if is_design_author {
            &[
                "read_file",
                "write_file",
                "edit_file",
                "code.search",
                "code.symbols",
                "code.calls",
                "code.value_flow",
                "code.query",
                "task.close",
                "turn.end",
            ]
        } else if is_design_agent {
            &[
                "read_file",
                "code.search",
                "code.symbols",
                "code.calls",
                "code.value_flow",
                "code.query",
                "task.close",
                "turn.end",
            ]
        } else {
            snap.subagent_role
                .and_then(ha_config::read_only_subagent_tools)
                .unwrap_or_else(|| default_allowed_tools(role))
        };
        let is_reviewer_subagent = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
        let mut tools: Vec<ToolDefinition> = if is_design_agent {
            core_tool_definitions_for_role(ConsoleAgentRole::Implicit)
                .into_iter()
                .filter(|t| allowed.contains(&t.name.as_str()))
                .collect()
        } else {
            Self::resolve_tools_for_role(role, snap.subagent_role)
        };
        // Remote (`local_president`) nodes operate under multi-level reporting:
        // self-adjudicate first, and escalate to Primary Global CEO via `ask.agent` (never `ask.user`).
        if !self.is_active_ceo_node() {
            tools.retain(|t| t.name != "ask.user");
        }

        let (mut messages, journal_len_at_start) =
            self.assemble_turn_context(task_id, snap, holder, role);

        // Honor task-level exponential error backoff before hitting providers again
        // (prevents back-to-back retry storms when child escalations or patrol wakeups re-enqueue a failing task).
        if let Some((err_count, wait_dur)) = self.remaining_task_error_backoff(task_id) {
            let mut bm = BTreeMap::new();
            bm.insert("attempt".into(), Value::from(err_count as u64));
            bm.insert("delayMs".into(), Value::from(wait_dur.as_millis() as u64));
            bm.insert(
                "error".into(),
                Value::String("consecutive_error_backoff".into()),
            );
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.retry", bm);
            let aborted_during_backoff = tokio::select! {
                biased;
                _ = abort_rx.changed() => *abort_rx.borrow(),
                _ = tokio::time::sleep(wait_dur) => false,
            };
            if aborted_during_backoff {
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.write_state()
                        .tasks
                        .insert(task_id.to_string(), rebuilt);
                }
                {
                    let mut st = self.write_state();
                    st.active.remove(task_id);
                    st.abort_txs.remove(task_id);
                }
                self.broadcast_update("task.updated", json!({ "taskId": task_id }));
                return Err(());
            }
        }

        let is_ceo_emergency_pool =
            ha_types::ConsoleAgentRole::from_agent_key(&holder) == ha_types::ConsoleAgentRole::Ceo;
        let is_design_pinned_model = holder.starts_with("design:");
        let mut used_failover = false;
        let mut tried_providers: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let endpoint_opt = match self.resolve_live_endpoint_with_meta_for_task(&snap).await {
            Ok(ep_meta) => {
                if !is_design_pinned_model && self.is_provider_circuit_open(&ep_meta.1) {
                    tried_providers.insert(ep_meta.1.clone());
                    let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                    if let Ok(Some(fb_meta)) = self
                        .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                        .await
                    {
                        used_failover = true;
                        tried_providers.insert(fb_meta.1.clone());
                        self.record_provider_failover_event(&ep_meta.1);
                        let mut fm = BTreeMap::new();
                        fm.insert(
                            "reason".into(),
                            Value::String("circuit_open_preflight".into()),
                        );
                        fm.insert("fromProvider".into(), Value::String(ep_meta.1.clone()));
                        fm.insert("fallbackProvider".into(), Value::String(fb_meta.1.clone()));
                        fm.insert(
                            "fallbackModel".into(),
                            Value::String(fb_meta.0.model.clone()),
                        );
                        let _ = self.store.append(
                            &self.store.journal_path(task_id),
                            "provider.failover",
                            fm,
                        );
                        Some(fb_meta)
                    } else {
                        // All enabled providers are circuit-open / unavailable: DO NOT hammer the
                        // broken provider. Pause cleanly and re-queue until recovery probe succeeds.
                        let mut om = BTreeMap::new();
                        om.insert("provider".into(), Value::String(ep_meta.1.clone()));
                        om.insert(
                            "reason".into(),
                            Value::String("all_providers_circuit_open".into()),
                        );
                        let _ = self.store.append(
                            &self.store.journal_path(task_id),
                            "provider.outage_paused",
                            om,
                        );
                        {
                            let mut st = self.write_state();
                            st.active.remove(task_id);
                            st.abort_txs.remove(task_id);
                            if !st.queue.iter().any(|id| id == task_id) {
                                st.queue.push_back(task_id.to_string());
                            }
                        }
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "reason": "provider_outage_paused" }),
                        );
                        return Err(());
                    }
                } else {
                    tried_providers.insert(ep_meta.1.clone());
                    Some(ep_meta)
                }
            }
            Err(err_msg) => {
                if let Ok(Some(fb_meta)) = self
                    .resolve_next_fallback_endpoint_with_meta_for_task(&snap, &mut tried_providers)
                    .await
                {
                    used_failover = true;
                    tried_providers.insert(fb_meta.1.clone());
                    let mut fm = BTreeMap::new();
                    fm.insert("reason".into(), Value::String(err_msg));
                    fm.insert("fallbackProvider".into(), Value::String(fb_meta.1.clone()));
                    fm.insert(
                        "fallbackModel".into(),
                        Value::String(fb_meta.0.model.clone()),
                    );
                    let _ = self.store.append(
                        &self.store.journal_path(task_id),
                        "provider.failover",
                        fm,
                    );
                    Some(fb_meta)
                } else {
                    let fail_summary = format!(
                        "任务「{}」因 Provider 解析失败而终止：{err_msg}",
                        snap.title
                    );
                    self.escalate_terminal_task_failure(
                        task_id,
                        &snap,
                        &holder,
                        snap.provider_id.as_deref().unwrap_or("default"),
                        "no-key",
                        "",
                        "provider.resolve_failed",
                        &fail_summary,
                        &[],
                        &tried_providers,
                        None,
                    );
                    None
                }
            }
        };
        let Some((endpoint, resolved_provider_id, resolved_key_id)) = endpoint_opt else {
            // Fall through to unified post-turn snapshot rebuild and active-lease cleanup below.
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            {
                let mut st = self.write_state();
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
            }
            self.broadcast_update("task.updated", json!({ "taskId": task_id }));
            return Err(());
        };

        self.note_task_live_endpoint(task_id, &resolved_provider_id, &endpoint.model);
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));

        let cache_key = Some(ha_operators::context_op::build_prompt_cache_key(
            snap.project_id.as_deref(),
            role,
            snap.subagent_role,
            "turn",
        ));
        let session_id = Some(format!("ha-task-{task_id}"));
        let debug_path = self.agent_debug_trace_path(&holder);
        messages = self
            .run_stream_loop(
                task_id,
                snap,
                holder,
                ws_root,
                abort_rx,
                messages,
                tools,
                endpoint,
                resolved_provider_id,
                resolved_key_id,
                used_failover,
                tried_providers,
                is_ceo_emergency_pool,
                cache_key,
                session_id,
                debug_path,
                role,
                allowed,
                is_reviewer_subagent,
            )
            .await;
        Ok(crate::LiveTurnContext {
            holder: holder.clone(),
            role,
            workspace_cwd: snap.workspace_cwd.clone(),
            checkpoint_count: snap.checkpoints.len(),
            seen_journal_len: journal_len_at_start,
            messages,
        })
    }

    /// Generates a strictly sequential, hierarchical, monotonically increasing request ID
    /// for the immutable bottom-layer debug ledger:
    /// `<projectId>.<role>.<sessionOrTicket>.req-<0001..>`
    pub fn next_hierarchical_request_id(
        &self,
        agent_key: &str,
        ticket_or_session: Option<&str>,
    ) -> String {
        let proj = ha_types::project_id_from_agent_key(agent_key);
        let proj_seg = if proj.is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            proj
        };
        let role_seg = match ConsoleAgentRole::from_agent_key(agent_key) {
            ConsoleAgentRole::Ceo => "ceo",
            ConsoleAgentRole::Explicit => "explicit",
            ConsoleAgentRole::Implicit => "implicit",
            ConsoleAgentRole::Memory => "memory",
            ConsoleAgentRole::Patrol => "patrol",
            ConsoleAgentRole::Auditor => "auditor",
        };
        let session_seg = ticket_or_session
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("s0");
        let trace_path = self.agent_debug_trace_path(agent_key);
        let req_seq = self.store.next_seq_for_path(&trace_path);
        format!("{proj_seg}.{role_seg}.{session_seg}.req-{:04}", req_seq)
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
