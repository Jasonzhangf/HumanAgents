//! Owns live-turn context setup, provider selection, streaming, and failure coordination.
//! `run_live_turn` composes `backend_dispatch` and `http_sse` for backend execution.
//! Returns turn context to the parent loop; protocol decoding stays in `ha-operators`
//! and task finalization stays in the parent turn lifecycle.
use super::*;

mod backend_dispatch;
mod http_sse;

impl KernelRuntime {
    fn record_turn_retry(
        &self,
        task_id: &str,
        attempt: usize,
        delay_ms: u64,
        err: &RetryError,
    ) -> Result<(), RetryError> {
        let mut receipt = BTreeMap::from([
            ("attempt".to_string(), json!(attempt)),
            ("maxRetries".into(), json!(ha_operators::retry_op::MAX_TRANSIENT_RETRIES)),
            ("delayMs".into(), json!(delay_ms)),
            ("errorCode".into(), json!(err.code)),
            ("errorKind".into(), json!(ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message))),
            ("error".into(), json!(err.message)),
        ]);
        self.store.append(&self.store.journal_path(task_id), "task.retry", receipt.clone())
            .map_err(|e| RetryError {
                code: "retry.journal".into(),
                message: e.to_string(),
                retryable: false,
            })?;
        receipt.insert("taskId".into(), json!(task_id));
        self.broadcast_update("task.retry", json!(receipt));
        Ok(())
    }

    /// Standalone calls (e.g. intake) have no live task to charge.
    pub async fn invoke_model_single_turn(
        &self,
        req: &ModelRequest,
        provider_id: &str,
        purpose: &str,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        self.invoke_auxiliary_model(req, provider_id, purpose, None, &mut RetryBudget::default()).await
    }

    pub(super) async fn invoke_auxiliary_model(
        &self,
        req: &ModelRequest,
        provider_id: &str,
        purpose: &str,
        task_id: Option<&str>,
        retries: &mut RetryBudget,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        if purpose != "intake" && self.get_startup_inference_gate().paused {
            return Err(RetryError {
                code: "startup_gate_paused".into(),
                message: "启动风暴保护门禁已暂停推理".into(),
                retryable: false,
            });
        }
        use ha_operators::context_op::budget::{Action, Budget, Stage};
        let budget = Budget::new(self.config.context_window_tokens, &req.endpoint, &req.tools);
        let cost = budget.tokens(&req.messages);
        if budget.decide(Stage::Auxiliary, cost) == Action::Reject {
            return Err(RetryError {
                code: "context.budget".into(),
                message: format!("{purpose} 预计输入 {cost} tokens，超过可用预算 {}", budget.limit),
                retryable: false,
            });
        }
        let client = self.client.clone();
        let t0 = std::time::Instant::now();
        let res = run_with_retry_budget(
            retries,
            2_000,
            None,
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
            |attempt, delay, err| task_id.map_or(Ok(()), |id| {
                self.record_turn_retry(id, attempt, delay, err)
            }),
        )
        .await;
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let error = res.as_ref().err();
        if !error.is_some_and(|err| err.code == "task.aborted") {
            self.record_provider_outcome(
                provider_id,
                res.is_ok(),
                elapsed_ms,
                Some(&req.endpoint.model),
                error.map(|err| err.message.as_str()),
            );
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
    ) -> Option<crate::LiveTurnContext> {
        let role = ConsoleAgentRole::from_agent_key(&holder);
        // Single-owner Turn Tool Policy computed ONCE at turn entry so the `tools` prefix sent
        // to upstream LLMs stays byte-stable across steps (preserving Prompt KV Cache!).
        let tool_policy = self.turn_tool_policy(role, Some(snap));

        let (mut messages, mut layout) = match self.assemble_turn_context(task_id, snap, holder, role) {
            Ok(context) => context,
            Err(err) => {
                self.report_turn_failure(task_id, "context.input_source", &err.to_string());
                return None;
            }
        };
        let journal_len_at_start = layout.journal_len;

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
                // Return `None` so caller's unified `finalize_turn` performs snapshot rebuild,
                // active/abort_tx cleanup, and SSE broadcast in one place.
                return None;
            }
        }

        let is_ceo_emergency_pool = ha_operators::fsm::lookup_role_policy_for_key(
            &holder,
            snap.subagent_role,
            snap.is_design_member(),
        )
        .can_manage_global_workspace;
        let is_design_pinned_model = snap.is_design_member();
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
                        // Never auto-freeze inference when no explicit fallback is available:
                        // proceed directly with the configured primary provider.
                        Some(ep_meta)
                    }
                } else {
                    tried_providers.insert(ep_meta.1.clone());
                    Some(ep_meta)
                }
            }
            Err(err_msg) => {
                if !is_design_pinned_model {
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
                } else {
                    let fail_summary = format!(
                        "Design 固定模型任务「{}」指定 Provider 不可用（禁止静默切换全局默认模型）：{err_msg}",
                        snap.title
                    );
                    self.escalate_terminal_task_failure(
                        task_id,
                        &snap,
                        &holder,
                        snap.provider_id.as_deref().unwrap_or("default"),
                        "no-key",
                        snap.model_override.as_deref().unwrap_or(""),
                        "provider.design_pinned_unavailable",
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
            // Return `None` to fall through to the single unified `finalize_turn` exit funnel.
            return None;
        };

        self.note_task_live_endpoint(task_id, &resolved_provider_id, &endpoint.model);
        self.append_inbox_notices(holder, &tool_policy.tools, &mut layout.inbox, &mut messages);
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));

        // Stateless read-only subagents (Planner / Reviewer / Auditor) share a project+role
        // `prompt_cache_key` so sequential & concurrent plans/reviews warm and hit the same
        // upstream sticky KV-cache prefix; stateful execution tasks isolate by `task_id`.
        let profile = ha_config::prompt_profile(role, snap.subagent_role);
        let task_cache_scope = (!(snap.subagent_role.is_some() && profile.shared_subagent_cache))
            .then_some(task_id);
        let cache_key = Some(ha_operators::context_op::build_prompt_cache_key(
            snap.project_id.as_deref(),
            role,
            snap.subagent_role,
            "turn",
            task_cache_scope,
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
                &tool_policy,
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
                &mut layout,
            )
            .await;
        Some(crate::LiveTurnContext {
            inbox: Some(layout.inbox),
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
