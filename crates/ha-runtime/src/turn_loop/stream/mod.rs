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
        let entry = self.store.append(&self.store.journal_path(task_id), "task.retry", receipt.clone())
            .map_err(|e| RetryError {
                code: "retry.journal".into(),
                message: e.to_string(),
                retryable: false,
            })?;
        self.record_task_execution_activity(
            task_id,
            "task.retry",
            &entry.ts,
            Some(&format!("退避重试第 {attempt} 次")),
        );
        receipt.insert("taskId".into(), json!(task_id));
        let mut payload = json!(receipt);
        self.attach_live_activity_fields(task_id, &mut payload);
        self.broadcast_update("task.retry", payload);
        Ok(())
    }

    /// Standalone single-turn gateway (e.g. `boot_graph`) with startup gate,
    /// auxiliary context budget check, default transient retries, and health recording.
    pub async fn invoke_model_single_turn(
        &self,
        req: &ModelRequest,
        provider_id: &str,
        purpose: &str,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let mut retries = RetryBudget::default();
        self.invoke_model_single_turn_with_options(
            req,
            provider_id,
            purpose,
            purpose == "intake",
            Some(ha_operators::context_op::budget::Stage::Auxiliary),
            true,
            Some(&mut retries),
            &mut |_| {},
        )
        .await
    }

    async fn invoke_model_codec_once(
        client: &reqwest::Client,
        req: &ModelRequest,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let mut raw_text = String::new();
        let mut streamed_text = String::new();
        let mut usage: Option<ModelUsage> = None;
        let mut err_opt: Option<RetryError> = None;
        invoke_model_codec(client, req, |evt| match evt {
            ModelEvent::TextDelta { delta } => {
                streamed_text.push_str(&delta);
                on_text_delta(&delta);
            }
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
            let final_text = if !raw_text.trim().is_empty() {
                raw_text
            } else {
                streamed_text
            };
            Ok((final_text, usage))
        }
    }

    /// Unified non-loop model gateway on `KernelRuntime` supporting cancellation.
    /// All standalone/single-turn model calls (`boot_graph`, `intake`, `codex_oauth` probe)
    /// route here so startup gate, transport dispatch (`agy://` vs HTTP), budget enforcement,
    /// SSE/delta accumulation, retry budget, and `provider_health` recording share one owner.
    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_model_single_turn_with_options(
        &self,
        req: &ModelRequest,
        provider_id: &str,
        purpose: &str,
        bypass_startup_gate: bool,
        budget_stage: Option<ha_operators::context_op::budget::Stage>,
        record_health: bool,
        retry_budget: Option<&mut RetryBudget>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        self.invoke_model_single_turn_cancellable(
            req,
            provider_id,
            purpose,
            bypass_startup_gate,
            budget_stage,
            record_health,
            retry_budget,
            None,
            on_text_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_model_single_turn_cancellable(
        &self,
        req: &ModelRequest,
        provider_id: &str,
        purpose: &str,
        bypass_startup_gate: bool,
        budget_stage: Option<ha_operators::context_op::budget::Stage>,
        record_health: bool,
        retry_budget: Option<&mut RetryBudget>,
        abort_rx: Option<&mut watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        use ha_operators::subjects::s10_provider_routing::{
            resolve_single_turn_transport, SingleTurnTransportRoute,
        };

        if abort_rx.as_deref().is_some_and(|rx| *rx.borrow()) {
            return Err(RetryError {
                code: "task.aborted".into(),
                message: "请求已取消".into(),
                retryable: false,
            });
        }
        if !bypass_startup_gate && self.get_startup_inference_gate().paused {
            return Err(RetryError {
                code: "startup_gate_paused".into(),
                message: "启动风暴保护门禁已暂停推理".into(),
                retryable: false,
            });
        }
        if let Some(stage) = budget_stage {
            use ha_operators::context_op::budget::{Action, Budget};
            let budget = Budget::new(self.config.context_window_tokens, &req.endpoint, &req.tools);
            let cost = budget.tokens(&req.messages);
            if budget.decide(stage, cost) == Action::Reject {
                return Err(RetryError {
                    code: "context.budget".into(),
                    message: format!("{purpose} 预计输入 {cost} tokens，超过可用预算 {}", budget.limit),
                    retryable: false,
                });
            }
        }
        let route = resolve_single_turn_transport(&req.endpoint.base_url)
            .map_err(|err| RetryError {
                code: "provider.invalid_url".into(),
                message: err,
                retryable: false,
            })?;
        let t0 = std::time::Instant::now();
        let res = match route {
            SingleTurnTransportRoute::RejectInvalidEndpoint { reason } => Err(RetryError {
                code: "provider.invalid_url".into(),
                message: reason,
                retryable: false,
            }),
            SingleTurnTransportRoute::AgyCli {
                prompt_mode,
                effort,
            } => {
                self.invoke_agy_single_turn(
                    req,
                    &prompt_mode,
                    effort.as_deref(),
                    abort_rx,
                    on_text_delta,
                )
                .await
            }
            SingleTurnTransportRoute::PiCli { .. } => {
                self.invoke_pi_single_turn(req, abort_rx, on_text_delta)
                    .await
            }
            SingleTurnTransportRoute::HttpCodec => match retry_budget {
                Some(retries) => {
                    let client = self.client.clone();
                    let delta_sink = std::sync::Mutex::new(on_text_delta);
                    let sink_ref = &delta_sink;
                    run_with_retry_budget(
                        retries,
                        2_000,
                        abort_rx.as_ref().map(|rx| (*rx).clone()),
                        |_| {
                            let c = client.clone();
                            let r = req.clone();
                            async move {
                                Self::invoke_model_codec_once(&c, &r, &mut |delta| {
                                    if let Ok(mut cb) = sink_ref.lock() {
                                        cb(delta);
                                    }
                                })
                                .await
                            }
                        },
                        |_, _, _| Ok(()),
                    )
                    .await
                }
                None => match abort_rx {
                    Some(rx) => {
                        tokio::select! {
                            biased;
                            _ = rx.wait_for(|v| *v) => Err(RetryError {
                                code: "task.aborted".into(),
                                message: "请求已取消".into(),
                                retryable: false,
                            }),
                            out = Self::invoke_model_codec_once(&self.client, req, on_text_delta) => out,
                        }
                    }
                    None => Self::invoke_model_codec_once(&self.client, req, on_text_delta).await,
                },
            },
        };
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        if record_health {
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
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(task_id), "task.retry", bm)
            {
                eprintln!(
                    "[ha-runtime][turn] failed to append task.retry backoff event for {task_id}: {err}"
                );
            }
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
        let used_failover;
        let mut tried_providers: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let primary_res = crate::subjects::s10_provider_routing::resolve_live_task_endpoint_via_chip(self, &snap).await;
        let entry_action = {
            use ha_operators::subjects::s10_provider_routing::{
                evaluate_primary_turn_entry_policy, PrimaryTurnEntryRequest,
            };
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: primary_res.is_ok(),
                is_design_pinned: is_design_pinned_model,
            })
            .map_err(|e| format!("primary turn entry policy error: {e}"))
        };
        let endpoint_opt = match (entry_action, primary_res) {
            (
                Ok(ha_operators::subjects::s10_provider_routing::PrimaryTurnEntryAction::UseResolvedPrimary),
                Ok(ep_meta),
            ) => {
                // Always enter each turn on the resolved primary provider; transient failover
                // happens strictly on actual in-turn failure and is never persisted/sticky.
                used_failover = false;
                tried_providers.insert(ep_meta.1.clone());
                Some(ep_meta)
            }
            (
                Ok(ha_operators::subjects::s10_provider_routing::PrimaryTurnEntryAction::FallbackOnPrimaryUnavailable),
                Err(err_msg),
            ) => {
                if let Ok(Some(fb_meta)) = crate::subjects::s10_provider_routing::resolve_next_fallback_via_chip(self, &snap, &mut tried_providers)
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
                    if let Err(err) = self.store.append(
                        &self.store.journal_path(task_id),
                        "provider.failover",
                        fm,
                    ) {
                        eprintln!(
                            "[ha-runtime][turn] failed to append provider.failover for {task_id}: {err}"
                        );
                    }
                    Some(fb_meta)
                } else {
                    used_failover = false;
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
            (
                Ok(ha_operators::subjects::s10_provider_routing::PrimaryTurnEntryAction::FailDesignPinnedUnavailable),
                Err(err_msg),
            ) => {
                used_failover = false;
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
            (Err(policy_err), _) => {
                used_failover = false;
                self.escalate_terminal_task_failure(
                    task_id,
                    &snap,
                    &holder,
                    snap.provider_id.as_deref().unwrap_or("default"),
                    "no-key",
                    snap.model_override.as_deref().unwrap_or(""),
                    "provider.policy_error",
                    &policy_err,
                    &[],
                    &tried_providers,
                    None,
                );
                None
            }
            _ => unreachable!("PrimaryTurnEntryAction matches Result branch"),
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
            checkpoint_count: layout.checkpoint_count,
            seen_journal_len: layout.journal_len,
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
    use ha_types::{MessageRole, ModelEndpointConfig, ModelMessage, ProviderProtocol};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_fake_sse_server(
        responses: Vec<(u16, &'static str, String)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 65536];
                let mut read_len = 0usize;
                loop {
                    let Ok(n) = socket.read(&mut buf[read_len..]).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    read_len += n;
                    if buf[..read_len].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let next = queue.lock().unwrap().pop_front();
                let Some((status, content_type, body)) = next else {
                    break;
                };
                let status_line = match status {
                    200 => "200 OK",
                    500 => "500 Internal Server Error",
                    _ => "400 Bad Request",
                };
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), handle)
    }

    fn make_test_runtime(data_root: PathBuf) -> Arc<KernelRuntime> {
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        KernelRuntime::new(cfg, false)
    }

    fn make_responses_request(base_url: String, model: &str) -> ModelRequest {
        ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url,
                api_key: None,
                model: model.to_string(),
                timeout_ms: Some(10_000),
                first_response_timeout_ms: 10_000,
                extra_headers: BTreeMap::new(),
                reasoning_effort: None,
            },
            messages: vec![ModelMessage {
                role: MessageRole::User,
                content: "ping".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }],
            tools: vec![],
            stream: true,
            cache_key: None,
            session_id: None,
        }
    }

    #[tokio::test]
    async fn single_turn_gateway_streams_deltas_and_returns_completed_text_and_usage() {
        let dir = std::env::temp_dir().join(format!(
            "ha-gateway-stream-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let sse_with_completed = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello, \"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"world!\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hello, world!\"}]}],\"usage\":{\"input_tokens\":15,\"output_tokens\":4,\"total_tokens\":19}}}\n\n",
        );
        let sse_delta_fallback = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"kind\\\":\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\\\"answer\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":6,\"total_tokens\":16}}}\n\n",
        );
        let (base_url, server_handle) = spawn_fake_sse_server(vec![
            (200, "text/event-stream", sse_with_completed.to_string()),
            (200, "text/event-stream", sse_delta_fallback.to_string()),
        ])
        .await;

        let rt = make_test_runtime(dir.clone());
        let req = make_responses_request(base_url, "gpt-5.4");

        let mut chunks_1 = Vec::new();
        let (text_1, usage_1) = rt
            .invoke_model_single_turn_with_options(
                &req,
                "live-sse",
                "intake",
                true,
                None,
                false,
                None,
                &mut |delta| chunks_1.push(delta.to_string()),
            )
            .await
            .expect("first SSE call should succeed");
        assert_eq!(chunks_1, vec!["Hello, ", "world!"]);
        assert_eq!(text_1, "Hello, world!");
        let u1 = usage_1.expect("usage should be decoded");
        assert_eq!(u1.input_tokens, Some(15));
        assert_eq!(u1.output_tokens, Some(4));
        assert_eq!(u1.total_tokens, Some(19));

        let mut chunks_2 = Vec::new();
        let (text_2, usage_2) = rt
            .invoke_model_single_turn_with_options(
                &req,
                "live-sse",
                "intake",
                true,
                None,
                false,
                None,
                &mut |delta| chunks_2.push(delta.to_string()),
            )
            .await
            .expect("second SSE call should fall back to streamed deltas");
        assert_eq!(chunks_2, vec!["{\"kind\":", "\"answer\"}"]);
        assert_eq!(text_2, "{\"kind\":\"answer\"}");
        let u2 = usage_2.expect("usage should be decoded on fallback");
        assert_eq!(u2.total_tokens, Some(16));

        server_handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn single_turn_gateway_records_health_under_resolved_provider_and_respects_flag() {
        let dir = std::env::temp_dir().join(format!(
            "ha-gateway-health-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let sse_ok = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}]}}\n\n",
        );
        let err_body = "{\"error\":{\"message\":\"upstream overloaded\"}}";
        let (base_url, server_handle) = spawn_fake_sse_server(vec![
            (200, "text/event-stream", sse_ok.to_string()),
            (200, "text/event-stream", sse_ok.to_string()),
            (500, "application/json", err_body.to_string()),
            (500, "application/json", err_body.to_string()),
        ])
        .await;

        let rt = make_test_runtime(dir.clone());
        {
            let mut st = rt.write_state();
            st.provider_pool.insert(
                "unrelated-provider".into(),
                ProviderPoolEntry {
                    id: "unrelated-provider".into(),
                    kind: "http".into(),
                    label: None,
                    enabled: true,
                    protocol: Some("responses".into()),
                    base_url: Some("http://127.0.0.1:4444".into()),
                    api_key: None,
                    profile: None,
                    model: Some("gpt-5.4".into()),
                    models: vec!["gpt-5.4".into()],
                    headers: BTreeMap::new(),
                    effort: None,
                    prompt_mode: None,
                    custom_system_prompt: None,
                    timeout_ms: None,
                    first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                },
            );
        }
        let req = make_responses_request(base_url, "gpt-5.4-live");

        // 1. record_health = false on success skips provider_health mutation.
        let ok_no_health = rt
            .invoke_model_single_turn_with_options(
                &req,
                "resolved-live-provider",
                "provider_probe",
                true,
                None,
                false,
                None,
                &mut |_| {},
            )
            .await
            .expect("probe success");
        assert_eq!(ok_no_health.0, "ok");
        {
            let st = rt.state.read().unwrap();
            assert!(!st.provider_health.contains_key("resolved-live-provider"));
            assert!(!st.provider_health.contains_key("unrelated-provider"));
        }

        // 2. record_health = true on success records under actual resolved provider_id + model.
        let ok_with_health = rt
            .invoke_model_single_turn_with_options(
                &req,
                "resolved-live-provider",
                "intake_repair",
                true,
                None,
                true,
                None,
                &mut |_| {},
            )
            .await
            .expect("recorded success");
        assert_eq!(ok_with_health.0, "ok");
        {
            let st = rt.state.read().unwrap();
            let h = st
                .provider_health
                .get("resolved-live-provider")
                .expect("resolved provider health should exist");
            assert_eq!(h.total_probes, 1);
            assert_eq!(h.total_failures, 0);
            assert_eq!(h.consecutive_failures, 0);
            assert_eq!(h.last_model.as_deref(), Some("gpt-5.4-live"));
            assert!(h.last_success_at_ms.is_some());
            assert!(!st.provider_health.contains_key("unrelated-provider"));
        }

        // 3. record_health = true on failure records failure under actual resolved provider_id + model.
        let err_with_health = rt
            .invoke_model_single_turn_with_options(
                &req,
                "resolved-live-provider",
                "intake_repair",
                true,
                None,
                true,
                None,
                &mut |_| {},
            )
            .await
            .expect_err("500 response should fail");
        assert_eq!(err_with_health.code, "provider.500");
        {
            let st = rt.state.read().unwrap();
            let h = st
                .provider_health
                .get("resolved-live-provider")
                .expect("resolved provider health should exist");
            assert_eq!(h.total_probes, 2);
            assert_eq!(h.total_failures, 1);
            assert_eq!(h.consecutive_failures, 1);
            assert_eq!(h.last_model.as_deref(), Some("gpt-5.4-live"));
            assert!(h
                .last_error
                .as_deref()
                .is_some_and(|m| m.contains("upstream overloaded")));
            assert!(!st.provider_health.contains_key("unrelated-provider"));
        }

        // 4. record_health = false on failure leaves provider_health completely untouched.
        let err_no_health = rt
            .invoke_model_single_turn_with_options(
                &req,
                "resolved-live-provider",
                "provider_probe",
                true,
                None,
                false,
                None,
                &mut |_| {},
            )
            .await
            .expect_err("500 probe should fail");
        assert_eq!(err_no_health.code, "provider.500");
        {
            let st = rt.state.read().unwrap();
            let h = st
                .provider_health
                .get("resolved-live-provider")
                .expect("resolved provider health should still exist");
            assert_eq!(h.total_probes, 2);
            assert_eq!(h.total_failures, 1);
            assert_eq!(h.consecutive_failures, 1);
            assert!(!st.provider_health.contains_key("unrelated-provider"));
        }

        server_handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn single_turn_transport_routes_agy_cli_and_rejects_invalid_scheme_without_retry() {
        let dir = std::env::temp_dir().join(format!(
            "ha-single-turn-transport-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = make_test_runtime(dir.clone());

        // 1. Invalid URL scheme fails immediately with provider.invalid_url and retryable = false.
        let invalid_req = make_responses_request("badscheme://broken-host".into(), "gpt-5.4");
        let err = rt
            .invoke_model_single_turn_cancellable(
                &invalid_req,
                "bad-provider",
                "intake",
                true,
                None,
                false,
                None,
                None,
                &mut |_| {},
            )
            .await
            .expect_err("invalid scheme must fail without hitting HTTP");
        assert_eq!(err.code, "provider.invalid_url");
        assert!(!err.retryable);

        // 2. Direct codec call with malformed URL yields non-retryable failure (never provider.network).
        let bad_http_req = make_responses_request("http://[::1]:badport".into(), "gpt-5.4");
        let codec_err = KernelRuntime::invoke_model_codec_once(&rt.client, &bad_http_req, &mut |_| {})
            .await
            .expect_err("malformed host/port must fail");
        assert_eq!(codec_err.code, "provider.invalid_url");
        assert!(!codec_err.retryable);

        // 3. Direct AGY single-turn execution against a temp executable fixture (parallel-safe, no env mutation).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin_path = dir.join("fake-agy");
            let reply_json =
                serde_json::json!({ "kind": "direct_reply", "answer": "agy-intake-ok" })
                    .to_string();
            let init_evt =
                serde_json::json!({ "event": "init", "init": { "model": "gemini-4-neon-medium" } })
                    .to_string();
            let delta_evt = serde_json::json!({
                "event": "step_update",
                "step_update": { "step_index": 1, "text_delta": reply_json, "usage": { "input_tokens": 11, "output_tokens": 4 } }
            })
            .to_string();
            let result_evt = serde_json::json!({
                "event": "result",
                "result": { "status": "SUCCESS", "response": reply_json, "usage": { "input_tokens": 11, "output_tokens": 4 } }
            })
            .to_string();
            let script = format!(
                "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}'\n",
                init_evt.replace('\'', "'\"'\"'"),
                delta_evt.replace('\'', "'\"'\"'"),
                result_evt.replace('\'', "'\"'\"'"),
            );
            std::fs::write(&bin_path, script).unwrap();
            let mut perms = std::fs::metadata(&bin_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin_path, perms).unwrap();

            let mut agy_req = make_responses_request(
                "agy://native?effort=medium".into(),
                "gemini-4-neon-medium",
            );
            agy_req.messages = vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "You are a router.".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "hello".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ];
            let mut streamed = Vec::new();
            let (text, usage) = rt
                .invoke_agy_single_turn_with_bin(
                    &bin_path,
                    &agy_req,
                    Some("medium"),
                    None,
                    &mut |d| streamed.push(d.to_string()),
                )
                .await
                .expect("AGY single-turn CLI invocation must succeed");
            assert!(text.contains("agy-intake-ok"), "{text}");
            assert!(!streamed.is_empty());
            assert_eq!(usage.and_then(|u| u.output_tokens), Some(4));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn turn_always_tries_primary_first_and_never_sticks_to_backup_after_recovery() {
        let dir = std::env::temp_dir().join(format!(
            "ha-primary-nonsticky-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        async fn spawn_mode_server(
            fail_flag: Arc<std::sync::atomic::AtomicBool>,
            reply_text: &'static str,
        ) -> (
            String,
            Arc<std::sync::atomic::AtomicUsize>,
            tokio::task::JoinHandle<()>,
        ) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let hits_bg = Arc::clone(&hits);
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let fail_now = fail_flag.load(std::sync::atomic::Ordering::SeqCst);
                    let hits_req = Arc::clone(&hits_bg);
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 65536];
                        let mut read_len = 0usize;
                        while read_len < buf.len() {
                            let Ok(n) = socket.read(&mut buf[read_len..]).await else {
                                return;
                            };
                            if n == 0 {
                                break;
                            }
                            read_len += n;
                            if buf[..read_len].windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        hits_req.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let (status, ct, body) = if fail_now {
                            (
                                "500 Internal Server Error",
                                "application/json",
                                "{\"error\":{\"message\":\"mock primary down\"}}".to_string(),
                            )
                        } else {
                            let evt = serde_json::json!({
                                "type": "response.completed",
                                "response": {
                                    "status": "completed",
                                    "output": [{
                                        "type": "message",
                                        "content": [{ "type": "output_text", "text": reply_text }]
                                    }]
                                }
                            })
                            .to_string();
                            ("200 OK", "text/event-stream", format!("data: {evt}\n\n"))
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    });
                }
            });
            (format!("http://127.0.0.1:{}", addr.port()), hits, handle)
        }

        let primary_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let backup_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (primary_url, primary_hits, primary_srv) =
            spawn_mode_server(Arc::clone(&primary_fail), "primary reply").await;
        let (backup_url, backup_hits, backup_srv) =
            spawn_mode_server(Arc::clone(&backup_fail), "backup reply").await;

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("rcc".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("primary-ws", &dir.to_string_lossy());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);
        {
            let mut st = rt.write_state();
            let mk_entry = |id: &str, url: &str, model: &str| ProviderPoolEntry {
                id: id.into(),
                kind: "http".into(),
                label: None,
                enabled: true,
                protocol: Some("responses".into()),
                base_url: Some(url.to_string()),
                api_key: None,
                profile: None,
                model: Some(model.to_string()),
                models: vec![model.to_string()],
                headers: BTreeMap::new(),
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: Some(5_000),
                first_response_timeout_ms: 5_000,
            };
            st.provider_pool.insert(
                "p-primary".into(),
                mk_entry("p-primary", &primary_url, "m-primary"),
            );
            st.provider_pool.insert(
                "p-backup".into(),
                mk_entry("p-backup", &backup_url, "m-backup"),
            );
            st.default_provider_id = Some("p-primary".into());
            st.default_model_id = Some("m-primary".into());
            st.subagent_defaults.insert(
                "explicit".into(),
                ha_config::SubagentDefaultConfig {
                    provider: Some("p-primary".into()),
                    model: Some("m-primary".into()),
                    fallback_provider: Some("p-backup".into()),
                    fallback_model: Some("m-backup".into()),
                    failover_strategy: Some("on_failure".into()),
                    ..Default::default()
                },
            );
        }

        // Trip primary circuit BEFORE turn 1 while primary server is actually UP:
        // Primary-first policy must NOT skip primary (`circuit_open_preflight` ablated).
        for _ in 0..3 {
            rt.record_provider_outcome("p-primary", false, 100, Some("m-primary"), Some("500"));
        }
        assert!(KernelRuntime::is_provider_circuit_open_in_state(&rt.read_state(), "p-primary"));

        let created = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Primary Non-Sticky Test".into(),
                    directive: "Reply briefly".into(),
                    project_id: Some(proj),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = created.snapshot.task_id.clone();

        // Phase 1: Turn 1 enters on primary directly and heals it (0 backup hits).
        let snap1 = rt.get_task(&tid).unwrap().snapshot;
        let (_tx1, mut abort_rx1) = tokio::sync::watch::channel(false);
        let ws_root = dir.clone();
        assert!(rt
            .run_live_turn(&tid, &snap1, &explicit, &ws_root, &mut abort_rx1)
            .await
            .is_some());
        assert!(
            primary_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "primary must be attempted directly in Phase 1"
        );
        assert_eq!(backup_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!KernelRuntime::is_provider_circuit_open_in_state(&rt.read_state(), "p-primary"));

        // Phase 2: Primary fails -> ephemeral failover hits backup once, WITHOUT mutating snap.provider_id.
        primary_fail.store(true, std::sync::atomic::Ordering::SeqCst);
        let snap2 = rt.get_task(&tid).unwrap().snapshot;
        let (_tx2, mut abort_rx2) = tokio::sync::watch::channel(false);
        assert!(rt
            .run_live_turn(&tid, &snap2, &explicit, &ws_root, &mut abort_rx2)
            .await
            .is_some());
        let backup_hits_after_failover = backup_hits.load(std::sync::atomic::Ordering::SeqCst);
        assert!(backup_hits_after_failover >= 1);
        assert_eq!(
            rt.get_task(&tid).unwrap().snapshot.provider_id,
            None,
            "ephemeral failover must never persist backup providerId onto task snapshot"
        );

        // Phase 3: Primary recovers -> next turn immediately uses primary again (backup hits unchanged!).
        primary_fail.store(false, std::sync::atomic::Ordering::SeqCst);
        let hits_before_recovery_turn = primary_hits.load(std::sync::atomic::Ordering::SeqCst);
        let snap3 = rt.get_task(&tid).unwrap().snapshot;
        let (_tx3, mut abort_rx3) = tokio::sync::watch::channel(false);
        assert!(rt
            .run_live_turn(&tid, &snap3, &explicit, &ws_root, &mut abort_rx3)
            .await
            .is_some());
        assert!(
            primary_hits.load(std::sync::atomic::Ordering::SeqCst) > hits_before_recovery_turn,
            "once primary recovers, next turn must default back to primary"
        );
        assert_eq!(
            backup_hits.load(std::sync::atomic::Ordering::SeqCst),
            backup_hits_after_failover,
            "recovered primary turn must not touch backup"
        );

        primary_srv.abort();
        backup_srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cross_protocol_failover_rebuilds_request_for_backup_protocol() {
        async fn spawn_capture_server(
            fail_500: bool,
            reply_protocol: &'static str,
            reply_text: &'static str,
        ) -> (
            String,
            Arc<Mutex<Vec<(String, serde_json::Value)>>>,
            tokio::task::JoinHandle<()>,
        ) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let captured = Arc::new(Mutex::new(Vec::new()));
            let captured_ref = Arc::clone(&captured);
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let captured_conn = Arc::clone(&captured_ref);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0_u8; 8192];
                        let mut head_end = None;
                        let mut content_length = 0usize;
                        loop {
                            let Ok(n) = socket.read(&mut chunk).await else {
                                break;
                            };
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if head_end.is_none() {
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    head_end = Some(pos);
                                    let head = String::from_utf8_lossy(&buf[..pos]);
                                    content_length = head
                                        .lines()
                                        .find_map(|line| {
                                            let (k, v) = line.split_once(':')?;
                                            k.eq_ignore_ascii_case("content-length")
                                                .then(|| v.trim().parse::<usize>().ok())
                                                .flatten()
                                        })
                                        .unwrap_or(0);
                                }
                            }
                            if let Some(pos) = head_end {
                                if buf.len() >= pos + 4 + content_length {
                                    break;
                                }
                            }
                        }
                        if let Some(pos) = head_end {
                            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
                            let body_slice = &buf[pos + 4..buf.len().min(pos + 4 + content_length)];
                            let json_body: serde_json::Value =
                                serde_json::from_slice(body_slice).unwrap_or(serde_json::Value::Null);
                            captured_conn.lock().unwrap().push((head, json_body));
                        }
                        let (status, ct, body) = if fail_500 {
                            (
                                "500 Internal Server Error",
                                "application/json",
                                r#"{"error":{"message":"primary down"}}"#.to_string(),
                            )
                        } else {
                            let sse = match reply_protocol {
                                "anthropic" => format!(
                                    "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\nevent: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{}}}}}\n\nevent: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\nevent: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":2}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
                                    serde_json::to_string(reply_text).unwrap()
                                ),
                                "openai-chat" => format!(
                                    "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}}}\n\ndata: [DONE]\n\n",
                                    serde_json::to_string(reply_text).unwrap()
                                ),
                                _ => {
                                    let evt = serde_json::json!({
                                        "type": "response.completed",
                                        "response": {
                                            "status": "completed",
                                            "output": [{
                                                "type": "message",
                                                "role": "assistant",
                                                "content": [{ "type": "output_text", "text": reply_text }]
                                            }]
                                        }
                                    })
                                    .to_string();
                                    format!("data: {evt}\n\n")
                                }
                            };
                            ("200 OK", "text/event-stream", sse)
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    });
                }
            });
            (format!("http://127.0.0.1:{}", addr.port()), captured, handle)
        }

        let run_pair = |primary_proto: &'static str,
                        backup_proto: &'static str,
                        expected_path: &'static str,
                        expected_auth_hdr: &'static str| async move {
                    let dir = std::env::temp_dir().join(format!(
                        "ha-cross-proto-failover-{}",
                        uuid::Uuid::new_v4().simple()
                    ));
                    std::fs::create_dir_all(&dir).unwrap();
                    let (primary_url, primary_caps, primary_srv) =
                        spawn_capture_server(true, primary_proto, "unused").await;
                    let (backup_url, backup_caps, backup_srv) =
                        spawn_capture_server(false, backup_proto, "backup cross-protocol reply").await;

                    let cfg = resolve_kernel_config(Some(ConfigOverrides {
                        data_root: Some(dir.clone()),
                        provider: Some("rcc".into()),
                        ..Default::default()
                    }));
                    let rt = KernelRuntime::new(cfg, true);
                    let ws = rt.create_workspace("cross-proto-ws", &dir.to_string_lossy());
                    let proj = ws.projects[0].id.clone();
                    let explicit = ha_types::default_explicit_agent_for_project(&proj);
                    {
                        let mut st = rt.write_state();
                        let mk_entry = |id: &str, proto: &str, url: &str, model: &str| {
                            ProviderPoolEntry {
                                id: id.into(),
                                kind: "http".into(),
                                label: None,
                                enabled: true,
                                protocol: Some(proto.into()),
                                base_url: Some(url.into()),
                                api_key: Some(format!("key-{proto}")),
                                profile: None,
                                model: Some(model.into()),
                                models: vec![model.into()],
                                headers: BTreeMap::new(),
                                effort: None,
                                prompt_mode: None,
                                custom_system_prompt: None,
                                timeout_ms: Some(5_000),
                                first_response_timeout_ms: 5_000,
                            }
                        };
                        st.provider_pool.insert(
                            "p-primary".into(),
                            mk_entry("p-primary", primary_proto, &primary_url, "m-primary"),
                        );
                        st.provider_pool.insert(
                            "p-backup".into(),
                            mk_entry("p-backup", backup_proto, &backup_url, "m-backup"),
                        );
                        st.default_provider_id = Some("p-primary".into());
                        st.default_model_id = Some("m-primary".into());
                        st.subagent_defaults.insert(
                            "explicit".into(),
                            ha_config::SubagentDefaultConfig {
                                provider: Some("p-primary".into()),
                                model: Some("m-primary".into()),
                                fallback_provider: Some("p-backup".into()),
                                fallback_model: Some("m-backup".into()),
                                failover_strategy: Some("on_failure".into()),
                                ..Default::default()
                            },
                        );
                    }

                    let created = rt
                        .create_task(
                            crate::TaskCreateInput {
                                title: format!("Cross-proto {primary_proto} -> {backup_proto}"),
                                directive: "Reply briefly".into(),
                                project_id: Some(proj),
                                creator_id: Some("user".into()),
                                agent_key: Some(explicit.clone()),
                                initial_owner: Some(explicit.clone()),
                                ..Default::default()
                            },
                            false,
                            crate::CreateTrustLevel::Internal,
                        )
                        .unwrap();
                    let tid = created.snapshot.task_id.clone();
                    let snap = rt.get_task(&tid).unwrap().snapshot;
                    let (_tx, mut abort_rx) = tokio::sync::watch::channel(false);
                    let ctx = rt
                        .run_live_turn(&tid, &snap, &explicit, &dir, &mut abort_rx)
                        .await
                        .expect("failover turn must succeed");
                    assert!(
                        !ctx.messages.is_empty(),
                        "live turn context must stay populated after failover"
                    );
                    assert!(
                        !primary_caps.lock().unwrap().is_empty(),
                        "{primary_proto}->{backup_proto}: primary must be attempted first"
                    );
                    let backup_reqs = backup_caps.lock().unwrap();
                    let (raw_head, raw_body) = backup_reqs
                        .last()
                        .expect("backup provider must receive rebuilt request");
                    let head_lower = raw_head.to_ascii_lowercase();
                    assert!(
                        raw_head.starts_with(expected_path),
                        "{primary_proto}->{backup_proto}: expected {expected_path}, got {raw_head}"
                    );
                    assert!(
                        head_lower.contains(&expected_auth_hdr.to_ascii_lowercase()),
                        "{primary_proto}->{backup_proto}: expected header {expected_auth_hdr}, got {raw_head}"
                    );
                    assert_eq!(raw_body["model"], "m-backup");
                    match backup_proto {
                        "anthropic" => {
                            assert!(raw_body["system"].is_array());
                            assert!(raw_body["messages"].is_array());
                            assert!(raw_body.get("input").is_none());
                            assert!(head_lower.contains("anthropic-version: 2023-06-01"));
                        }
                        "openai-chat" => {
                            assert!(raw_body["messages"].is_array());
                            assert_eq!(raw_body["stream_options"]["include_usage"], true);
                            assert!(raw_body.get("input").is_none());
                            assert!(raw_body.get("system").is_none());
                        }
                        "responses" => {
                            assert!(raw_body["input"].is_array());
                            assert!(raw_body.get("messages").is_none());
                            assert!(raw_body.get("system").is_none());
                        }
                        other => panic!("unexpected backup proto {other}"),
                    }

                    primary_srv.abort();
                    backup_srv.abort();
                    let _ = std::fs::remove_dir_all(&dir);
        };
        tokio::join!(
            run_pair("responses", "anthropic", "POST /v1/messages ", "x-api-key: key-anthropic"),
            run_pair("anthropic", "openai-chat", "POST /v1/chat/completions ", "authorization: Bearer key-openai-chat"),
            run_pair("openai-chat", "responses", "POST /v1/responses ", "authorization: Bearer key-responses"),
        );
    }
}
