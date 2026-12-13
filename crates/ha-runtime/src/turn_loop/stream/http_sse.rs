use super::*;
use ha_operators::fsm::{
    dag_next, LiveStreamStepBranch, LiveStreamStepNode, LIVE_STREAM_STEP_DAG,
};
use std::ops::ControlFlow;

type ModelAttemptSuccess = (
    String,
    String,
    Vec<ToolCall>,
    Option<ModelUsage>,
    u64,
    Option<u64>,
);

struct StreamRetryState {
    request: ModelRequest,
    provider_id: String,
    key_id: String,
    tried_providers: std::collections::HashSet<String>,
    used_failover: bool,
}

struct StreamRetryOutcome {
    result: Option<Result<ModelAttemptSuccess, RetryError>>,
    endpoint: ha_types::ModelEndpointConfig,
    provider_id: String,
    key_id: String,
    tried_providers: std::collections::HashSet<String>,
    used_failover: bool,
}

impl KernelRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_stream_loop(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        ws_root: &PathBuf,
        abort_rx: &mut watch::Receiver<bool>,
        mut messages: Vec<ModelMessage>,
        tool_policy: &ha_operators::fsm::TurnToolPolicy,
        mut endpoint: ha_types::ModelEndpointConfig,
        mut resolved_provider_id: String,
        mut resolved_key_id: String,
        mut used_failover: bool,
        mut tried_providers: std::collections::HashSet<String>,
        is_ceo_emergency_pool: bool,
        cache_key: Option<String>,
        session_id: Option<String>,
        debug_path: PathBuf,
        role: ConsoleAgentRole,
        mut layout: super::super::context::TurnLayout,
    ) -> Vec<ModelMessage> {
        let journal_len_at_start = layout.journal_len;
        let tools = &tool_policy.tools;
        let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut turn_tool_trace: Vec<String> = Vec::new();
        let mut step_index: usize = 0;
        let mut last_clock_at = std::time::Instant::now();
        let mut empty_nudge_count: u8 = 0;
        let mut authority_nudge_count: u8 = 0;
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;

        let (stat_agent_cat, stat_work_role) =
            crate::stats::classify_task_agent_and_role(holder, snap);
        let holder_proj = ha_types::project_id_from_agent_key(holder);
        let stat_project_id = if !holder_proj.is_empty()
            && !ha_types::is_global_project(holder_proj)
            && holder_proj != "framework-monitor"
        {
            holder_proj.to_string()
        } else {
            snap.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| ha_types::canonical_project_id(s).to_string())
                .unwrap_or_else(|| holder_proj.to_string())
        };

        loop {
            let mut current = LIVE_STREAM_STEP_DAG.entry;
            let mut step_flow = ControlFlow::Continue(());
            let mut call_latency_ms: u64 = 0;
            let mut model_ok: Option<ModelAttemptSuccess> = None;
            let mut model_err: Option<RetryError> = None;
            let mut prepared = None;
            let mut reached_exit = false;

            for _ in 0..LIVE_STREAM_STEP_DAG.nodes.len() {
                let branch = match current {
                    LiveStreamStepNode::CheckAbortOrAgyBranch => {
                        if *abort_rx.borrow() {
                            step_flow = ControlFlow::Break(());
                            Some(LiveStreamStepBranch::Aborted)
                        } else if let Some((agy_prompt_mode, agy_effort)) =
                            crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url)
                        {
                            (
                                step_flow,
                                endpoint,
                                resolved_provider_id,
                                resolved_key_id,
                                used_failover,
                                tried_providers,
                                turn_file_changes,
                            ) = self
                                .run_agy_stream_branch(
                                    task_id,
                                    snap,
                                    holder,
                                    endpoint,
                                    resolved_provider_id,
                                    resolved_key_id,
                                    used_failover,
                                    tried_providers,
                                    turn_file_changes,
                                    &messages,
                                    agy_prompt_mode,
                                    agy_effort,
                                    abort_rx,
                                )
                                .await;
                            Some(LiveStreamStepBranch::HandledByAgy)
                        } else {
                            Some(LiveStreamStepBranch::HttpStream)
                        }
                    }
                    LiveStreamStepNode::PrepareClockAndCompaction => {
                        step_index += 1;
                        if step_index > 1 && last_clock_at.elapsed().as_secs() >= 600 {
                            let step_iso = chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                            let anchor = ha_operators::context_op::build_step_clock_anchor(
                                snap.turn_count + 1,
                                step_index,
                                &step_iso,
                                Some(last_clock_at.elapsed().as_secs()),
                            );
                            messages.push(ModelMessage {
                                role: MessageRole::User,
                                content: anchor,
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: None,
                            });
                            last_clock_at = std::time::Instant::now();
                        }
                        let mut req = ModelRequest {
                            endpoint: endpoint.clone(),
                            messages: messages.clone(),
                            tools: tools.clone(),
                            stream: true,
                            cache_key: cache_key.clone(),
                            session_id: session_id.clone(),
                        };
                        let result = tokio::select! {
                            biased;
                            _ = abort_rx.changed() => None,
                            result = self.compact_turn_context(task_id, snap, &mut layout, &mut req) => Some(result),
                        };
                        match result {
                            None => {
                                step_flow = ControlFlow::Break(());
                                Some(LiveStreamStepBranch::Aborted)
                            }
                            Some(Ok(folded)) => {
                                if folded {
                                    messages = req.messages.clone();
                                }
                                prepared = Some(req);
                                Some(LiveStreamStepBranch::Next)
                            }
                            Some(Err(reason)) => {
                                let failure = BTreeMap::from([
                                    ("code".into(), json!(reason.code)),
                                    ("message".into(), json!(reason.message)),
                                    ("retryable".into(), json!(reason.retryable)),
                                ]);
                                if let Err(err) = self.store.append(
                                    &self.store.journal_path(task_id), "task.failed", failure,
                                ) {
                                    eprintln!("prepare context {task_id}: {reason}, journal: {err}");
                                }
                                self.ensure_terminal_checkpoint_and_summary(
                                    task_id, "failed", Some(&reason.to_string()), "上下文准备", &turn_file_changes,
                                );
                                step_flow = ControlFlow::Break(());
                                Some(LiveStreamStepBranch::PreparationFailed)
                            }
                        }
                    }
                    LiveStreamStepNode::InvokeModelWithRetry => {
                        let req = prepared.take().expect("only an admitted request reaches invoke");
                        let call_started = std::time::Instant::now();
                        let retry_outcome = self
                            .invoke_stream_step_with_retry(
                                task_id,
                                req,
                                snap,
                                resolved_provider_id.clone(),
                                resolved_key_id.clone(),
                                tried_providers.clone(),
                                used_failover,
                                holder,
                                &stat_project_id,
                                stat_agent_cat,
                                stat_work_role,
                                tools,
                                &messages,
                                step_index,
                                abort_rx,
                            )
                            .await;
                        endpoint = retry_outcome.endpoint;
                        resolved_provider_id = retry_outcome.provider_id;
                        resolved_key_id = retry_outcome.key_id;
                        tried_providers = retry_outcome.tried_providers;
                        used_failover = retry_outcome.used_failover;
                        match retry_outcome.result {
                            None => {
                                step_flow = if *abort_rx.borrow() {
                                    ControlFlow::Break(())
                                } else {
                                    ControlFlow::Continue(())
                                };
                                Some(LiveStreamStepBranch::Aborted)
                            }
                            Some(Ok(ok_out)) => {
                                call_latency_ms = call_started.elapsed().as_millis() as u64;
                                model_ok = Some(ok_out);
                                Some(LiveStreamStepBranch::ModelSucceeded)
                            }
                            Some(Err(err)) => {
                                call_latency_ms = call_started.elapsed().as_millis() as u64;
                                model_err = Some(err);
                                Some(LiveStreamStepBranch::ModelFailed)
                            }
                        }
                    }
                    LiveStreamStepNode::HandleModelOutputFsm => {
                        let ok_out = model_ok
                            .take()
                            .expect("ModelSucceeded edge guarantees model_ok");
                        step_flow = self
                            .handle_stream_step_model_output(
                                task_id,
                                snap,
                                holder,
                                ws_root,
                                abort_rx,
                                tool_policy,
                                &mut messages,
                                &mut endpoint,
                                &mut resolved_provider_id,
                                &mut resolved_key_id,
                                &mut used_failover,
                                &mut tried_providers,
                                is_ceo_emergency_pool,
                                &debug_path,
                                role,
                                journal_len_at_start,
                                step_index,
                                &mut empty_nudge_count,
                                &mut authority_nudge_count,
                                &mut turn_file_changes,
                                &mut turn_tool_trace,
                                &mut last_failed_tool,
                                &mut consecutive_tool_failures,
                                &stat_project_id,
                                stat_agent_cat,
                                stat_work_role,
                                call_latency_ms,
                                ok_out,
                            )
                            .await;
                        Some(LiveStreamStepBranch::Next)
                    }
                    LiveStreamStepNode::HandleModelErrorFsm => {
                        let err = model_err
                            .take()
                            .expect("ModelFailed edge guarantees model_err");
                        step_flow = self
                            .handle_stream_step_model_error(
                                task_id,
                                snap,
                                holder,
                                abort_rx,
                                tools,
                                &messages,
                                &mut endpoint,
                                &mut resolved_provider_id,
                                &mut resolved_key_id,
                                &mut tried_providers,
                                &turn_file_changes,
                                step_index,
                                &stat_project_id,
                                stat_agent_cat,
                                stat_work_role,
                                call_latency_ms,
                                err,
                            );
                        Some(LiveStreamStepBranch::Next)
                    }
                    LiveStreamStepNode::FinalizeStreamStep => {
                        reached_exit = true;
                        None
                    }
                };

                if current == LIVE_STREAM_STEP_DAG.exit {
                    break;
                }
                let cond = branch.expect("non-exit node in LIVE_STREAM_STEP_DAG must emit branch");
                current = dag_next(&LIVE_STREAM_STEP_DAG, current, cond)
                    .expect("LIVE_STREAM_STEP_DAG edge must be registered");
            }

            debug_assert!(
                reached_exit,
                "LIVE_STREAM_STEP_DAG must reach FinalizeStreamStep within node budget"
            );
            if matches!(step_flow, ControlFlow::Break(())) {
                break;
            }
        }
        messages
    }

    async fn invoke_stream_step_with_retry(
        self: &Arc<Self>,
        task_id: &str,
        req: ModelRequest,
        snap: &TaskSnapshot,
        provider_id: String,
        key_id: String,
        tried_providers: std::collections::HashSet<String>,
        used_failover: bool,
        holder: &str,
        stat_project_id: &str,
        stat_agent_cat: &str,
        stat_work_role: &str,
        tools: &[ha_types::ToolDefinition],
        messages: &[ModelMessage],
        step_index: usize,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> StreamRetryOutcome {
        let client = self.client.clone();
        let state = Arc::new(tokio::sync::Mutex::new(StreamRetryState {
            request: req,
            provider_id,
            key_id,
            tried_providers,
            used_failover,
        }));
        let runtime = Arc::clone(self);
        let snapshot = Arc::new(snap.clone());
        let switch_attempt = ha_operators::retry_op::TRANSIENT_RETRIES_BEFORE_FAILOVER + 1;
        let retry_state = Arc::clone(&state);
        let holder = holder.to_string();
        let stat_project_id = stat_project_id.to_string();
        let stat_agent_cat = stat_agent_cat.to_string();
        let stat_work_role = stat_work_role.to_string();
        let tool_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();
        let message_count = messages.len();
        let retry_fut = run_with_retry(
            ha_operators::retry_op::MAX_TRANSIENT_RETRIES,
            2_000,
            move |attempt| {
                let c = client.clone();
                let state = Arc::clone(&retry_state);
                let runtime = Arc::clone(&runtime);
                let snapshot = Arc::clone(&snapshot);
                let holder = holder.clone();
                let stat_project_id = stat_project_id.clone();
                let stat_agent_cat = stat_agent_cat.clone();
                let stat_work_role = stat_work_role.clone();
                let tool_names = tool_names.clone();
                async move {
                    let mut request = state.lock().await;
                    let r = &request.request;
                    let attempt_started = std::time::Instant::now();
                    let mut first_token_ms: Option<u64> = None;
                    let mut text = String::new();
                    let mut reasoning = String::new();
                    let mut calls: Vec<ToolCall> = Vec::new();
                    let mut usage: Option<ModelUsage> = None;
                    let mut err_opt: Option<RetryError> = None;
                    invoke_model_codec(&c, r, |evt| match evt {
                        ModelEvent::ReasoningDelta { delta } => {
                            if first_token_ms.is_none() {
                                first_token_ms =
                                    Some(attempt_started.elapsed().as_millis() as u64);
                            }
                            reasoning.push_str(&delta);
                        }
                        ModelEvent::FirstToken
                        | ModelEvent::TextDelta { .. }
                        | ModelEvent::ToolCall { .. } => {
                            if first_token_ms.is_none() {
                                first_token_ms =
                                    Some(attempt_started.elapsed().as_millis() as u64);
                            }
                        }
                        ModelEvent::Completed {
                            text: t,
                            tool_calls,
                            usage: u,
                        } => {
                            if first_token_ms.is_none() {
                                first_token_ms =
                                    Some(attempt_started.elapsed().as_millis() as u64);
                            }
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
                    })
                    .await;
                    let attempt_duration_ms = attempt_started.elapsed().as_millis() as u64;
                    if let Some(e) = err_opt {
                        let kind = ha_operators::fsm::classify_turn_error_kind(&e.code, &e.message);
                        let should_try_fallback = attempt < ha_operators::retry_op::MAX_TRANSIENT_RETRIES
                            && kind != ha_operators::fsm::TurnErrorKind::Aborted
                            && (!e.retryable || attempt == switch_attempt - 1);
                        if should_try_fallback {
                            let exclude: Vec<String> =
                                request.tried_providers.iter().cloned().collect();
                            let fallback_candidate = match runtime
                                .resolve_next_healthy_fallback_endpoint(&snapshot, &exclude)
                                .await
                            {
                                Ok(candidate) => candidate,
                                Err(resolve_error) => {
                                    eprintln!(
                                        "provider fallback resolution for task {task_id}: {resolve_error}"
                                    );
                                    None
                                }
                            };
                            let decision = ha_operators::fsm::evaluate_turn_error_transition(
                                kind,
                                fallback_candidate.is_some(),
                            );
                            if let (
                                Some((fallback_endpoint, fallback_provider, fallback_key)),
                                ha_operators::fsm::TurnErrorDecision::Failover { .. },
                            ) = (fallback_candidate, decision)
                            {
                                request.tried_providers.insert(fallback_provider.clone());
                                runtime.record_stream_provider_failover(
                                    task_id,
                                    &holder,
                                    &request.provider_id,
                                    &request.key_id,
                                    &request.request.endpoint,
                                    &fallback_provider,
                                    &fallback_endpoint,
                                    &e,
                                    kind,
                                    &request.tried_providers,
                                    &stat_project_id,
                                    &stat_agent_cat,
                                    &stat_work_role,
                                    &tool_names,
                                    message_count,
                                    step_index,
                                );
                                request.provider_id = fallback_provider;
                                request.key_id = fallback_key;
                                request.request.endpoint = fallback_endpoint;
                                request.used_failover = true;
                                return Err(RetryError { retryable: true, ..e });
                            }
                        }
                        Err(e)
                    } else {
                        Ok((
                            text,
                            reasoning,
                            calls,
                            usage,
                            attempt_duration_ms,
                            first_token_ms,
                        ))
                    }
                }
            },
            |attempt, delay_ms, err| {
                let total_retry_attempt = attempt;
                let error_kind =
                    ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message);
                let mut rm = BTreeMap::new();
                rm.insert("attempt".into(), Value::from(total_retry_attempt as u64));
                rm.insert(
                    "maxRetries".into(),
                    Value::from(ha_operators::retry_op::MAX_TRANSIENT_RETRIES as u64),
                );
                rm.insert("delayMs".into(), Value::from(delay_ms));
                rm.insert("errorCode".into(), Value::String(err.code.clone()));
                rm.insert("errorKind".into(), json!(error_kind));
                rm.insert("error".into(), Value::String(err.message.clone()));
                let _ = self
                    .store
                    .append(&self.store.journal_path(task_id), "task.retry", rm);
                self.broadcast_update(
                    "task.retry",
                    json!({
                        "taskId": task_id,
                        "attempt": total_retry_attempt,
                        "maxRetries": ha_operators::retry_op::MAX_TRANSIENT_RETRIES,
                        "delayMs": delay_ms,
                        "errorCode": err.code,
                        "errorKind": error_kind,
                        "error": err.message,
                    }),
                );
            },
        );

        let result = tokio::select! {
            biased;
            _ = abort_rx.changed() => None,
            r = retry_fut => Some(r),
        };
        let state = state.lock().await;
        StreamRetryOutcome {
            result,
            endpoint: state.request.endpoint.clone(),
            provider_id: state.provider_id.clone(),
            key_id: state.key_id.clone(),
            tried_providers: state.tried_providers.clone(),
            used_failover: state.used_failover,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_stream_provider_failover(
        &self,
        task_id: &str,
        holder: &str,
        from_provider: &str,
        from_key: &str,
        from_endpoint: &ha_types::ModelEndpointConfig,
        to_provider: &str,
        to_endpoint: &ha_types::ModelEndpointConfig,
        err: &RetryError,
        error_kind: ha_operators::fsm::TurnErrorKind,
        tried_providers: &std::collections::HashSet<String>,
        stat_project_id: &str,
        stat_agent_cat: &str,
        stat_work_role: &str,
        tool_names: &[String],
        message_count: usize,
        step_index: usize,
    ) {
        self.record_provider_outcome(
            from_provider,
            false,
            0,
            Some(&from_endpoint.model),
            Some(&err.message),
        );
        self.record_provider_failover_event(from_provider);
        let now_utc = chrono::Utc::now();
        let _ = ha_operators::error_sample_op::save_error_sample(
            &self.config.data_root,
            ha_operators::error_sample_op::ErrorSampleRecord {
                sample_id: format!(
                    "err-{}-{}",
                    now_utc.timestamp_millis(),
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                ),
                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ts_ms: now_utc.timestamp_millis(),
                phase: "execution.failover".into(),
                code: err.code.clone(),
                message: err.message.clone(),
                retryable: err.retryable,
                provider_id: from_provider.to_string(),
                key_id: from_key.to_string(),
                model: from_endpoint.model.clone(),
                task_id: Some(task_id.to_string()),
                agent_key: Some(holder.to_string()),
                project_id: Some(stat_project_id.to_string()),
                tried_providers: tried_providers.iter().cloned().collect(),
                request_context: Some(json!({
                    "messageCount": message_count,
                    "toolNames": tool_names,
                    "stepIndex": step_index,
                    "baseUrl": from_endpoint.base_url,
                })),
                raw_response_tail: Vec::new(),
            },
        );
        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ts_ms: now_utc.timestamp_millis(),
            provider_id: from_provider.to_string(),
            key_id: from_key.to_string(),
            model: from_endpoint.model.clone(),
            project_id: stat_project_id.to_string(),
            agent_key: holder.to_string(),
            agent_category: stat_agent_cat.to_string(),
            work_role: stat_work_role.to_string(),
            task_id: Some(task_id.to_string()),
            ok: false,
            error_code: Some(err.code.clone()),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            total_tokens: 0,
            latency_ms: 0,
        });
        let mut event = BTreeMap::new();
        event.insert("fromProvider".into(), Value::String(from_provider.to_string()));
        event.insert("fromModel".into(), Value::String(from_endpoint.model.clone()));
        event.insert("toProvider".into(), Value::String(to_provider.to_string()));
        event.insert("toModel".into(), Value::String(to_endpoint.model.clone()));
        event.insert("errorKind".into(), json!(error_kind));
        event.insert("error".into(), Value::String(err.message.clone()));
        if let Err(write_error) = self.store.append(
            &self.store.journal_path(task_id),
            "provider.failover",
            event,
        ) {
            eprintln!("provider.failover {task_id}: {write_error}");
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_stream_step_model_output(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        ws_root: &PathBuf,
        abort_rx: &mut watch::Receiver<bool>,
        tool_policy: &ha_operators::fsm::TurnToolPolicy,
        messages: &mut Vec<ModelMessage>,
        endpoint: &mut ha_types::ModelEndpointConfig,
        resolved_provider_id: &mut String,
        resolved_key_id: &mut String,
        used_failover: &mut bool,
        tried_providers: &mut std::collections::HashSet<String>,
        is_ceo_emergency_pool: bool,
        debug_path: &PathBuf,
        role: ConsoleAgentRole,
        journal_len_at_start: usize,
        step_index: usize,
        empty_nudge_count: &mut u8,
        authority_nudge_count: &mut u8,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        turn_tool_trace: &mut Vec<String>,
        last_failed_tool: &mut Option<String>,
        consecutive_tool_failures: &mut u8,
        stat_project_id: &str,
        stat_agent_cat: &str,
        stat_work_role: &str,
        call_latency_ms: u64,
        ok_out: ModelAttemptSuccess,
    ) -> ControlFlow<()> {
        let (text, reasoning, tool_calls, usage, model_duration_ms, first_token_ms) = ok_out;
        let tools = &tool_policy.tools;

        self.clear_task_error_backoff(task_id);
        let now_utc = chrono::Utc::now();
        let u_in = usage.as_ref().and_then(|u| u.input_tokens).unwrap_or(0);
        let u_out = usage.as_ref().and_then(|u| u.output_tokens).unwrap_or(0);
        let u_cached = usage
            .as_ref()
            .and_then(|u| u.cached_input_tokens)
            .unwrap_or(0);
        let u_tot = usage
            .as_ref()
            .and_then(|u| u.total_tokens)
            .unwrap_or(u_in + u_out);
        let round_model_timing = ha_operators::stats_op::compute_round_model_timing(
            &endpoint.model,
            &text,
            &tool_calls,
            usage.as_ref(),
            model_duration_ms,
            first_token_ms,
        );
        if !(tool_calls.is_empty() && text.trim().is_empty()) {
            self.record_provider_outcome(
                resolved_provider_id,
                true,
                call_latency_ms,
                Some(&endpoint.model),
                None,
            );
        }
        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ts_ms: now_utc.timestamp_millis(),
            provider_id: resolved_provider_id.clone(),
            key_id: resolved_key_id.clone(),
            model: endpoint.model.clone(),
            project_id: stat_project_id.to_string(),
            agent_key: holder.clone(),
            agent_category: stat_agent_cat.to_string(),
            work_role: stat_work_role.to_string(),
            task_id: Some(task_id.to_string()),
            ok: true,
            error_code: None,
            input_tokens: u_in,
            output_tokens: u_out,
            cached_input_tokens: u_cached,
            total_tokens: u_tot,
            latency_ms: call_latency_ms,
        });

        if self.save_success_logs_enabled() {
            let req_id = self.next_hierarchical_request_id(
                holder,
                snap.ticket_id.as_deref().or(Some(task_id)),
            );
            let cache_hit =
                usage
                    .as_ref()
                    .and_then(|u| match (u.input_tokens, u.cached_input_tokens) {
                        (Some(i), Some(c)) if i > 0 => {
                            Some(((c as f64 / i as f64) * 1000.0).round() / 10.0)
                        }
                        _ => None,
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
                json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit, "timing": round_model_timing }),
            );
            let _ = self.store.append(debug_path, "debug.exchange", dbg_data);
        }

        if !reasoning.trim().is_empty() {
            let mut rm = BTreeMap::new();
            rm.insert("text".into(), Value::String(reasoning.clone()));
            rm.insert("modelTiming".into(), round_model_timing.clone());
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "model.reasoning", rm);
        }

        if !text.is_empty() {
            let mut tm = BTreeMap::new();
            tm.insert("text".into(), Value::String(text.clone()));
            tm.insert("modelTiming".into(), round_model_timing.clone());
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "model.text", tm);
        }

        let is_design_agent = tool_policy.is_design_agent;
        let has_agent_creator = snap
            .creator_id
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty() && c != holder && c != "user");
        let is_already_closed = tool_calls.is_empty()
            && !text.trim().is_empty()
            && self
                .get_task(task_id)
                .is_some_and(|t| t.snapshot.stage == Some(ha_types::TaskStage::Closed));
        let is_non_explicit_worker = !is_design_agent
            && matches!(
                ConsoleAgentRole::from_agent_key(holder),
                ConsoleAgentRole::Implicit
            );
        let has_inflight_delegations =
            tool_calls.is_empty() && !text.trim().is_empty() && self.has_inflight_delegations(task_id);
        let has_pending_timer =
            tool_calls.is_empty() && !text.trim().is_empty() && self.has_pending_timer(task_id);

        let counters = ha_operators::fsm::TurnStepCounters {
            step_index,
            empty_nudge_count: *empty_nudge_count,
            authority_nudge_count: *authority_nudge_count,
            used_failover: *used_failover,
            tried_provider_count: tried_providers.len(),
        };
        let output_ctx = ha_operators::fsm::TurnModelOutputContext {
            has_tool_calls: !tool_calls.is_empty(),
            has_text: !text.trim().is_empty(),
            is_design_agent,
            is_non_explicit_worker,
            has_agent_creator,
            is_already_closed,
            has_inflight_delegations,
            has_pending_timer,
            is_ceo_emergency_pool,
        };
        let mut decision = ha_operators::fsm::evaluate_turn_model_output(&counters, &output_ctx);

        if matches!(
            decision,
            ha_operators::fsm::TurnStepDecision::TryFailoverOnEmptyResponse
        ) {
            if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                .resolve_next_fallback_endpoint_with_meta_for_task(snap, tried_providers)
                .await
            {
                if tried_providers.insert(fb_pid.clone()) {
                    *used_failover = true;
                    *empty_nudge_count = 0;
                    let mut fm = BTreeMap::new();
                    fm.insert(
                        "fromProvider".into(),
                        Value::String(resolved_provider_id.clone()),
                    );
                    fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                    fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                    fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                    fm.insert(
                        "error".into(),
                        Value::String("consecutive_empty_responses".into()),
                    );
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "provider.failover", fm);
                    *endpoint = fb_ep;
                    *resolved_provider_id = fb_pid;
                    *resolved_key_id = fb_key;
                    return ControlFlow::Continue(());
                }
            }
            decision = ha_operators::fsm::evaluate_empty_response_retry(&counters);
        }

        match decision {
            ha_operators::fsm::TurnStepDecision::TryFailoverOnEmptyResponse => {
                unreachable!("handled above")
            }
            ha_operators::fsm::TurnStepDecision::RetryEmptyResponse {
                next_empty_count,
                delay_secs,
                append_nudge,
                nudge_text,
            } => {
                *empty_nudge_count = next_empty_count;
                let mut rm = BTreeMap::new();
                rm.insert("attempt".into(), Value::from(*empty_nudge_count as u64));
                rm.insert("delaySecs".into(), Value::from(delay_secs));
                rm.insert(
                    "reason".into(),
                    Value::String("upstream_empty_response".into()),
                );
                let _ = self.store.append(
                    &self.store.journal_path(task_id),
                    "task.empty_response_retry",
                    rm,
                );
                tokio::select! {
                    _ = abort_rx.changed() => {
                        if *abort_rx.borrow() {
                            return ControlFlow::Break(());
                        }
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                }
                if append_nudge {
                    messages.push(ModelMessage {
                        role: MessageRole::User,
                        content: nudge_text.to_string(),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
                ControlFlow::Continue(())
            }
            ha_operators::fsm::TurnStepDecision::FailTerminalEmptyResponse { max_retries } => {
                let empty_err = format!(
                    "上游模型连续 {} 次返回空响应（无正文且无工具调用），任务未完成且拒绝伪装成功收口（已执行 {} 次工具调用）。",
                    max_retries,
                    turn_tool_trace.len()
                );
                self.escalate_terminal_task_failure(
                    task_id,
                    snap,
                    holder,
                    resolved_provider_id,
                    resolved_key_id,
                    &endpoint.model,
                    "UPSTREAM_EMPTY_RESPONSE",
                    &empty_err,
                    turn_file_changes,
                    tried_providers,
                    Some(json!({
                        "messageCount": messages.len(),
                        "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                        "stepIndex": step_index,
                    })),
                );
                ControlFlow::Break(())
            }
            ha_operators::fsm::TurnStepDecision::NudgeExitContract {
                next_authority_count,
                nudge_text,
                ..
            } => {
                messages.push(ModelMessage {
                    role: MessageRole::Assistant,
                    content: text,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
                *authority_nudge_count = next_authority_count;
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: nudge_text.to_string(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
                ControlFlow::Continue(())
            }
            ha_operators::fsm::TurnStepDecision::FailMissingExitContract { for_non_explicit } => {
                messages.push(ModelMessage {
                    role: MessageRole::Assistant,
                    content: text.clone(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
                if for_non_explicit {
                    let issue_report = if !text.trim().is_empty() {
                        format!(
                            "执行方连续未调用停机合同工具（turn.end / ask.agent / permission.request），框架拒绝自动转换为审批，任务按契约违规显式失败：{}",
                            text.trim()
                        )
                    } else {
                        "执行方连续未调用停机合同工具且无输出，框架拒绝自动转换为审批，任务按契约违规显式失败。"
                            .to_string()
                    };
                    if let Err(err) = commit_checkpoint(
                        &self.store,
                        task_id,
                        CommitCheckpointInput {
                            outcome: "failed".into(),
                            summary: issue_report.clone(),
                            turn_count: snap.turn_count,
                            compressed: Some(CompressedCheckpoint {
                                summary: issue_report.clone(),
                                purpose: Some(snap.title.clone()),
                                process: Some("非显式执行方未调用合法收口工具，显式失败".into()),
                                result: Some(issue_report.clone()),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: turn_file_changes.clone(),
                            }),
                            recovery_state: None,
                        },
                    ) {
                        self.report_checkpoint_failure(task_id, &err);
                        return ControlFlow::Break(());
                    }
                    let mut fm = BTreeMap::new();
                    fm.insert("code".into(), Value::String("missing_exit_contract".into()));
                    fm.insert("message".into(), Value::String(issue_report.clone()));
                    fm.insert("retryable".into(), Value::Bool(false));
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "task.failed", fm);
                    let _ = self.return_ownership_to_creator(
                        task_id,
                        snap,
                        holder,
                        "failed",
                        None,
                        &issue_report,
                    );
                } else {
                    let cleaned_text = Self::strip_zero_width_and_trim(&text);
                    if !cleaned_text.is_empty()
                        && matches!(
                            ConsoleAgentRole::from_agent_key(holder),
                            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                        )
                    {
                        self.append_chat(
                            "assistant",
                            &cleaned_text,
                            Some(holder),
                            Some(task_id),
                            &[],
                        );
                    }
                    let fail_msg = if !cleaned_text.is_empty() {
                        format!(
                            "显式 Agent 连续未调用合法收口工具（task.close / ask.user / task.create / task.handoff），框架拒绝自动转换为人类审批，任务显式失败：{}",
                            cleaned_text.chars().take(240).collect::<String>()
                        )
                    } else {
                        "显式 Agent 连续未调用合法收口工具且无输出，框架拒绝自动转换为人类审批，任务显式失败。"
                            .to_string()
                    };
                    if let Err(err) = commit_checkpoint(
                        &self.store,
                        task_id,
                        CommitCheckpointInput {
                            outcome: "failed".into(),
                            summary: fail_msg.clone(),
                            turn_count: snap.turn_count,
                            compressed: Some(CompressedCheckpoint {
                                summary: fail_msg.clone(),
                                purpose: Some(snap.title.clone()),
                                process: Some("未调用合法收口工具，框架拒绝兜底转换".into()),
                                result: Some(fail_msg.clone()),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: turn_file_changes.clone(),
                            }),
                            recovery_state: None,
                        },
                    ) {
                        self.report_checkpoint_failure(task_id, &err);
                        return ControlFlow::Break(());
                    }
                    let mut fm = BTreeMap::new();
                    fm.insert("code".into(), Value::String("missing_exit_contract".into()));
                    fm.insert("message".into(), Value::String(fail_msg));
                    fm.insert("retryable".into(), Value::Bool(false));
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "task.failed", fm);
                }
                ControlFlow::Break(())
            }
            ha_operators::fsm::TurnStepDecision::CompletePlainText => {
                messages.push(ModelMessage {
                    role: MessageRole::Assistant,
                    content: text.clone(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
                let process_text = if turn_tool_trace.is_empty() {
                    "直接模型推理并输出结论".to_string()
                } else {
                    format!(
                        "执行 {} 次工具调用：{}",
                        turn_tool_trace.len(),
                        turn_tool_trace
                            .iter()
                            .take(10)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" → ")
                    )
                };
                let summary: String = text.chars().take(240).collect();
                if let Err(err) = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "succeeded".into(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(snap.title.clone()),
                            process: Some(process_text),
                            result: Some(text.clone()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: turn_file_changes.clone(),
                        }),
                        recovery_state: None,
                    },
                ) {
                    self.report_checkpoint_failure(task_id, &err);
                    return ControlFlow::Break(());
                }
                let est_tokens = messages.iter().map(|m| m.content.len() / 4).sum();
                let _ = self.store.ensure_hierarchical_checkpoint_index(
                    task_id,
                    est_tokens,
                    self.config.context_window_tokens,
                );
                if is_design_agent {
                    if let Ok(closed_design) = ha_operators::task_ops::task_close_op(
                        &self.store,
                        task_id,
                        "admin",
                        &[],
                        "succeeded",
                        Some(&summary),
                    ) {
                        self.cache_task_snapshot_and_dequeue(task_id, closed_design);
                    }
                    self.broadcast_update(
                        "task.updated",
                        json!({ "taskId": task_id, "closed": true, "outcome": "succeeded" }),
                    );
                } else {
                    let _ = self.return_ownership_to_creator(
                        task_id,
                        snap,
                        holder,
                        "succeeded",
                        None,
                        &summary,
                    );
                    if matches!(
                        ConsoleAgentRole::from_agent_key(holder),
                        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                    ) {
                        self.append_chat("assistant", &text, Some(holder), Some(task_id), &[]);
                    }
                }
                ControlFlow::Break(())
            }
            ha_operators::fsm::TurnStepDecision::ExecuteToolCalls => {
                let cleaned_text = Self::strip_zero_width_and_trim(&text);
                if matches!(
                    ConsoleAgentRole::from_agent_key(holder),
                    ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                ) && !cleaned_text.is_empty()
                {
                    self.append_chat("assistant", &cleaned_text, Some(holder), Some(task_id), &[]);
                }
                messages.push(ModelMessage {
                    role: MessageRole::Assistant,
                    content: text,
                    images: Vec::new(),
                    tool_calls: tool_calls.clone(),
                    tool_call_id: None,
                });
                let batch_outcome = self
                    .execute_turn_tools(
                        task_id,
                        snap,
                        holder,
                        role,
                        ws_root,
                        tool_policy,
                        tool_calls,
                        &round_model_timing,
                        abort_rx,
                        super::super::tool_exec::TurnToolState {
                            messages: std::mem::take(messages),
                            turn_file_changes: std::mem::take(turn_file_changes),
                            turn_tool_trace: std::mem::take(turn_tool_trace),
                            last_failed_tool: last_failed_tool.take(),
                            consecutive_tool_failures: *consecutive_tool_failures,
                            consumed_journal_len: journal_len_at_start,
                        },
                    )
                    .await;
                let turn_ended = batch_outcome.turn_ended;
                *messages = batch_outcome.state.messages;
                *turn_file_changes = batch_outcome.state.turn_file_changes;
                *turn_tool_trace = batch_outcome.state.turn_tool_trace;
                *last_failed_tool = batch_outcome.state.last_failed_tool;
                *consecutive_tool_failures = batch_outcome.state.consecutive_tool_failures;
                if turn_ended {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_stream_step_model_error(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        abort_rx: &mut watch::Receiver<bool>,
        tools: &[ha_types::ToolDefinition],
        messages: &[ModelMessage],
        endpoint: &ha_types::ModelEndpointConfig,
        resolved_provider_id: &str,
        resolved_key_id: &str,
        tried_providers: &mut std::collections::HashSet<String>,
        turn_file_changes: &[FileChangeRecord],
        step_index: usize,
        stat_project_id: &str,
        stat_agent_cat: &str,
        stat_work_role: &str,
        call_latency_ms: u64,
        err: RetryError,
    ) -> ControlFlow<()> {
        self.record_provider_outcome(
            resolved_provider_id,
            false,
            0,
            Some(&endpoint.model),
            Some(&err.message),
        );
        let error_kind = if *abort_rx.borrow() {
            ha_operators::fsm::TurnErrorKind::Aborted
        } else {
            ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message)
        };

        if error_kind == ha_operators::fsm::TurnErrorKind::Aborted {
            return ControlFlow::Break(());
        }
        let err_summary = format!(
            "Provider 执行失败（provider={} model={} kind={:?} code={}）：{}",
            resolved_provider_id, endpoint.model, error_kind, err.code, err.message
        );
        let now_utc = chrono::Utc::now();
        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ts_ms: now_utc.timestamp_millis(),
            provider_id: resolved_provider_id.to_string(),
            key_id: resolved_key_id.to_string(),
            model: endpoint.model.clone(),
            project_id: stat_project_id.to_string(),
            agent_key: holder.clone(),
            agent_category: stat_agent_cat.to_string(),
            work_role: stat_work_role.to_string(),
            task_id: Some(task_id.to_string()),
            ok: false,
            error_code: Some(err.code.clone()),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            total_tokens: 0,
            latency_ms: call_latency_ms,
        });
        self.escalate_terminal_task_failure(
            task_id,
            snap,
            holder,
            resolved_provider_id,
            resolved_key_id,
            &endpoint.model,
            &err.code,
            &err_summary,
            turn_file_changes,
            tried_providers,
            Some(json!({
                "messageCount": messages.len(),
                "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                "stepIndex": step_index,
                "baseUrl": endpoint.base_url,
                "errorKind": error_kind,
            })),
        );
        ControlFlow::Break(())
    }
}

#[cfg(test)]
mod stream_retry_failover_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry, SubagentDefaultConfig};
    use ha_operators::task_ops::TaskCreateInput;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct TestDirectory(std::path::PathBuf);

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn spawn_400_then_success_server() -> (
        String,
        Arc<AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_for_server = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let request_index = requests_for_server.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let mut header_end = None;
                    let mut content_length = 0usize;
                    loop {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                for line in String::from_utf8_lossy(&bytes[..pos]).lines() {
                                    if let Some((key, value)) = line.split_once(':') {
                                        if key.eq_ignore_ascii_case("content-length") {
                                            content_length = value.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if header_end.is_some_and(|end| bytes.len() >= end + content_length) {
                            break;
                        }
                    }
                    if request_index == 0 {
                        let response = "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = socket.write_all(response.as_bytes()).await;
                    } else {
                        let payload = format!(
                            "event: response.completed\ndata: {}\n\n",
                            json!({
                                "type": "response.completed",
                                "response": {
                                    "id": "retry-fallback-success",
                                    "status": "completed",
                                    "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
                                }
                            })
                        );
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            payload.len(), payload
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), requests, handle)
    }

    async fn run_http_400_case(with_fallback: bool) -> (
        Result<ModelAttemptSuccess, RetryError>,
        usize,
        Vec<ha_types::JournalEntry>,
        String,
    ) {
        let dir = std::env::temp_dir().join(format!(
            "ha-http-retry-failover-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _directory = TestDirectory(dir.clone());
        let (base_url, requests, server) = spawn_400_then_success_server().await;
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("rcc".into()),
            rcc_base_url: Some(base_url.clone()),
            model: Some("retry-test-model".into()),
            ..Default::default()
        }));
        let runtime = Arc::new(KernelRuntime::new(cfg, false));
        if with_fallback {
            runtime
                .upsert_provider_pool_entry(ProviderPoolEntry {
                    id: "retry-fallback".into(),
                    kind: "http".into(),
                    label: Some("Retry fallback".into()),
                    enabled: true,
                    protocol: Some("responses".into()),
                    base_url: Some(base_url),
                    api_key: None,
                    profile: None,
                    model: Some("retry-test-model".into()),
                    models: vec!["retry-test-model".into()],
                    headers: BTreeMap::new(),
                    effort: None,
                    prompt_mode: None,
                    custom_system_prompt: None,
                    timeout_ms: None,
                    first_response_timeout_ms: 45_000,
                })
                .unwrap();
            runtime
                .update_provider_defaults(
                    None,
                    None,
                    BTreeMap::from([(
                        "implicit".into(),
                        SubagentDefaultConfig {
                            fallback_provider: Some("retry-fallback".into()),
                            ..Default::default()
                        },
                    )]),
                )
                .unwrap();
        }
        let workspace = runtime.create_workspace("retry-test", dir.to_str().unwrap());
        let project_id = workspace.projects[0].id.clone();
        let holder = ha_types::default_implicit_agent_for_project(&project_id);
        let task = runtime
            .create_task(
                TaskCreateInput {
                    title: "Retry HTTP 400 failover".into(),
                    directive: "Exercise provider failover on a non-retryable HTTP error".into(),
                    project_id: Some(project_id.clone()),
                    agent_key: Some(holder.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let (endpoint, provider_id, key_id) = runtime
            .resolve_live_endpoint_with_meta_for_task(&task.snapshot)
            .await
            .unwrap();
        let request = ModelRequest {
            endpoint: endpoint.clone(),
            messages: vec![ModelMessage {
                role: MessageRole::User,
                content: "retry contract test".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            }],
            tools: Vec::new(),
            stream: true,
            cache_key: None,
            session_id: None,
        };
        let (_abort_tx, mut abort_rx) = tokio::sync::watch::channel(false);
        let outcome = runtime
            .invoke_stream_step_with_retry(
                &task.snapshot.task_id,
                request,
                &task.snapshot,
                provider_id.clone(),
                key_id,
                std::collections::HashSet::from([provider_id]),
                false,
                &holder,
                &project_id,
                "implicit",
                "implicit",
                &[],
                &[],
                1,
                &mut abort_rx,
            )
            .await;
        let result = outcome.result.unwrap();
        let events = runtime.store.replay(&runtime.store.journal_path(&task.snapshot.task_id));
        let final_provider = outcome.provider_id;
        server.abort();
        (result, requests.load(Ordering::SeqCst), events, final_provider)
    }

    #[tokio::test(start_paused = true)]
    async fn non_retryable_http_error_switches_to_an_untried_fallback_once() {
        let (result, requests, events, final_provider) = run_http_400_case(true).await;
        assert!(result.is_ok(), "the fallback must recover the request");
        assert_eq!(requests, 2, "one primary 400 and one fallback request are expected");
        assert_eq!(final_provider, "retry-fallback");
        assert_eq!(
            events.iter().filter(|event| event.kind == "provider.failover").count(),
            1,
            "a provider switch must have one durable failover record"
        );
        assert_eq!(
            events.iter().filter(|event| event.kind == "task.retry").count(),
            1,
            "the fallback request consumes one shared retry"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn non_retryable_http_error_without_a_fallback_stays_visible_and_does_not_retry() {
        let (result, requests, events, final_provider) = run_http_400_case(false).await;
        let error = result.unwrap_err();
        assert!(!error.retryable);
        assert_eq!(error.code, "provider.400");
        assert_eq!(requests, 1, "without a candidate, the non-retryable request must stop");
        assert_eq!(final_provider, "rcc-responses");
        assert!(!events.iter().any(|event| event.kind == "provider.failover"));
        assert!(!events.iter().any(|event| event.kind == "task.retry"));
    }
}
