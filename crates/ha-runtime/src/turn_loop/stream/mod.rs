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

    /// Unified non-loop model gateway on `KernelRuntime`.
    /// All standalone/single-turn model calls (`boot_graph`, `intake`, `codex_oauth` probe)
    /// route here so startup gate, budget enforcement, SSE/delta accumulation, retry budget,
    /// and `provider_health` recording share one authoritative implementation.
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
        let t0 = std::time::Instant::now();
        let res = match retry_budget {
            Some(retries) => {
                let client = self.client.clone();
                let delta_sink = std::sync::Mutex::new(on_text_delta);
                let sink_ref = &delta_sink;
                run_with_retry_budget(
                    retries,
                    2_000,
                    None,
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
            None => Self::invoke_model_codec_once(&self.client, req, on_text_delta).await,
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
}
