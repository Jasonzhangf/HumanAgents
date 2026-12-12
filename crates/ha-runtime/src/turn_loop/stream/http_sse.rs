use super::*;
impl KernelRuntime {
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
        journal_len_at_start: usize,
    ) -> Vec<ModelMessage> {
        let tools = &tool_policy.tools;
        let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut turn_tool_trace: Vec<String> = Vec::new();
        let mut step_index: usize = 0;
        let mut last_clock_at = std::time::Instant::now();
        let mut empty_nudge_count: u8 = 0;
        let mut authority_nudge_count: u8 = 0;
        let mut live_compactions: u8 = 0;
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;

        loop {
            if *abort_rx.borrow() {
                break;
            }
            // Managed AGY CLI Execution Branch (`base_url = "agy://<prompt_mode>?effort=<effort>"`):
            // Reuses the task's persisted `--conversation` ID with incremental user input so
            // AGY prompt KV caches stay warm across turns, rotating cleanly at the token limit.
            if let Some((agy_prompt_mode, agy_effort)) =
                crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url)
            {
                let flow;
                (
                    flow,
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
                match flow {
                    std::ops::ControlFlow::Break(()) => break,
                    std::ops::ControlFlow::Continue(()) => continue,
                }
            }
            step_index += 1;
            if step_index > 1 && last_clock_at.elapsed().as_secs() >= 600 {
                let step_iso =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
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

            (messages, live_compactions) = self
                .compact_turn_context(
                    task_id,
                    snap,
                    &endpoint,
                    &tools,
                    &cache_key,
                    &session_id,
                    messages,
                    live_compactions,
                )
                .await;
            let req = ModelRequest {
                endpoint: endpoint.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                stream: true,
                cache_key: cache_key.clone(),
                session_id: session_id.clone(),
            };
            let client = self.client.clone();
            let transient_retry_limit =
                ha_operators::fsm::compute_transient_retry_limit(used_failover);
            let retry_fut = run_with_retry(
                transient_retry_limit,
                2_000,
                |_| {
                    let c = client.clone();
                    let r = req.clone();
                    async move {
                        let attempt_started = std::time::Instant::now();
                        let mut first_token_ms: Option<u64> = None;
                        let mut text = String::new();
                        let mut reasoning = String::new();
                        let mut calls: Vec<ToolCall> = Vec::new();
                        let mut usage: Option<ModelUsage> = None;
                        let mut err_opt: Option<RetryError> = None;
                        invoke_model_codec(&c, &r, |evt| match evt {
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
                            Err(e)
                        } else {
                            Ok((text, reasoning, calls, usage, attempt_duration_ms, first_token_ms))
                        }
                    }
                },
                |attempt, delay_ms, err| {
                    let error_kind =
                        ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message);
                    let mut rm = BTreeMap::new();
                    rm.insert("attempt".into(), Value::from(attempt as u64));
                    rm.insert("maxRetries".into(), Value::from(transient_retry_limit as u64));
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
                            "attempt": attempt,
                            "maxRetries": transient_retry_limit,
                            "delayMs": delay_ms,
                            "errorCode": err.code,
                            "errorKind": error_kind,
                            "error": err.message,
                        }),
                    );
                },
            );
            let call_started = std::time::Instant::now();
            let res = tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        break;
                    }
                    continue;
                }
                r = retry_fut => r,
            };
            let call_latency_ms = call_started.elapsed().as_millis() as u64;
            let (stat_agent_cat, stat_work_role) =
                crate::stats::classify_task_agent_and_role(&holder, &snap);
            let holder_proj = ha_types::project_id_from_agent_key(&holder);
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

            match res {
                Ok((text, reasoning, tool_calls, usage, model_duration_ms, first_token_ms)) => {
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
                            &resolved_provider_id,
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
                        project_id: stat_project_id.clone(),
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
                            &holder,
                            snap.ticket_id.as_deref().or(Some(task_id)),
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
                            json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit, "timing": round_model_timing }),
                        );
                        let _ = self.store.append(&debug_path, "debug.exchange", dbg_data);
                    }

                    if !reasoning.trim().is_empty() {
                        let mut rm = BTreeMap::new();
                        rm.insert("text".into(), Value::String(reasoning.clone()));
                        rm.insert("modelTiming".into(), round_model_timing.clone());
                        let _ = self.store.append(
                            &self.store.journal_path(task_id),
                            "model.reasoning",
                            rm,
                        );
                    }

                    if !text.is_empty() {
                        let mut tm = BTreeMap::new();
                        tm.insert("text".into(), Value::String(text.clone()));
                        tm.insert("modelTiming".into(), round_model_timing.clone());
                        let _ =
                            self.store
                                .append(&self.store.journal_path(task_id), "model.text", tm);
                    }

                    // Single-owner Turn Loop FSM transition decision (`turn_fsm_op`):
                    // evaluates empty-response retry/failover, tool execution, and exit-contract enforcement.
                    let is_design_agent = tool_policy.is_design_agent;
                    let has_agent_creator = snap
                        .creator_id
                        .as_deref()
                        .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                        .unwrap_or(false);
                    let is_already_closed = tool_calls.is_empty()
                        && !text.trim().is_empty()
                        && self
                            .get_task(task_id)
                            .map(|t| t.snapshot.stage == Some(ha_types::TaskStage::Closed))
                            .unwrap_or(false);
                    let is_non_explicit_worker = !is_design_agent
                        && matches!(
                            ConsoleAgentRole::from_agent_key(&holder),
                            ConsoleAgentRole::Implicit
                        );
                    let has_inflight_delegations =
                        tool_calls.is_empty() && !text.trim().is_empty() && self.has_inflight_delegations(task_id);
                    let has_pending_timer =
                        tool_calls.is_empty() && !text.trim().is_empty() && self.has_pending_timer(task_id);

                    let counters = ha_operators::fsm::TurnStepCounters {
                        step_index,
                        empty_nudge_count,
                        authority_nudge_count,
                        used_failover,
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
                    let mut decision =
                        ha_operators::fsm::evaluate_turn_model_output(&counters, &output_ctx);

                    if matches!(decision, ha_operators::fsm::TurnStepDecision::TryFailoverOnEmptyResponse) {
                        if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                            .resolve_next_fallback_endpoint_with_meta_for_task(
                                &snap,
                                &mut tried_providers,
                            )
                            .await
                        {
                            if tried_providers.insert(fb_pid.clone()) {
                                used_failover = true;
                                empty_nudge_count = 0;
                                let mut fm = BTreeMap::new();
                                fm.insert(
                                    "fromProvider".into(),
                                    Value::String(resolved_provider_id.clone()),
                                );
                                fm.insert(
                                    "fromModel".into(),
                                    Value::String(endpoint.model.clone()),
                                );
                                fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                                fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                                fm.insert(
                                    "error".into(),
                                    Value::String("consecutive_empty_responses".into()),
                                );
                                let _ = self.store.append(
                                    &self.store.journal_path(task_id),
                                    "provider.failover",
                                    fm,
                                );
                                endpoint = fb_ep;
                                resolved_provider_id = fb_pid;
                                resolved_key_id = fb_key;
                                continue;
                            }
                        }
                        // No fallback available -> evaluate bounded empty-response retry / terminal failure.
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
                            empty_nudge_count = next_empty_count;
                            let mut rm = BTreeMap::new();
                            rm.insert("attempt".into(), Value::from(empty_nudge_count as u64));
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
                                        break;
                                    }
                                }
                                _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                            }
                            // Do NOT push an empty assistant message into `messages`, as empty assistant turns
                            // cause upstream models to keep repeating empty responses.
                            if append_nudge {
                                messages.push(ModelMessage {
                                    role: MessageRole::User,
                                    content: nudge_text.to_string(),
                                    images: Vec::new(),
                                    tool_calls: Vec::new(),
                                    tool_call_id: None,
                                });
                            }
                            continue;
                        }
                        ha_operators::fsm::TurnStepDecision::FailTerminalEmptyResponse { max_retries } => {
                            let empty_err = format!(
                                "上游模型连续 {} 次返回空响应（无正文且无工具调用），任务未完成且拒绝伪装成功收口（已执行 {} 次工具调用）。",
                                max_retries,
                                turn_tool_trace.len()
                            );
                            self.escalate_terminal_task_failure(
                                task_id,
                                &snap,
                                &holder,
                                &resolved_provider_id,
                                &resolved_key_id,
                                &endpoint.model,
                                "UPSTREAM_EMPTY_RESPONSE",
                                &empty_err,
                                &turn_file_changes,
                                &tried_providers,
                                Some(json!({
                                    "messageCount": messages.len(),
                                    "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                    "stepIndex": step_index,
                                })),
                            );
                            break;
                        }
                        ha_operators::fsm::TurnStepDecision::NudgeExitContract {
                            next_authority_count,
                            nudge_text,
                            ..
                        } => {
                            // Append-only KV-cache discipline: append assistant text then user nudge.
                            messages.push(ModelMessage {
                                role: MessageRole::Assistant,
                                content: text.clone(),
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: None,
                            });
                            authority_nudge_count = next_authority_count;
                            messages.push(ModelMessage {
                                role: MessageRole::User,
                                content: nudge_text.to_string(),
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: None,
                            });
                            continue;
                        }
                        ha_operators::fsm::TurnStepDecision::FailMissingExitContract {
                            for_non_explicit,
                        } => {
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
                                let _ = commit_checkpoint(
                                    &self.store,
                                    task_id,
                                    CommitCheckpointInput {
                                        outcome: "failed".into(),
                                        summary: issue_report.clone(),
                                        turn_count: snap.turn_count + 1,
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
                                );
                                let mut fm = BTreeMap::new();
                                fm.insert("code".into(), Value::String("missing_exit_contract".into()));
                                fm.insert("message".into(), Value::String(issue_report.clone()));
                                fm.insert("retryable".into(), Value::Bool(false));
                                let _ = self
                                    .store
                                    .append(&self.store.journal_path(task_id), "task.failed", fm);
                                let _ = self.return_ownership_to_creator(
                                    task_id,
                                    &snap,
                                    &holder,
                                    "failed",
                                    None,
                                    &issue_report,
                                );
                            } else {
                                // Passive Framework Invariant: NEVER auto-convert an unclosed plain-text
                                // turn into a synthetic human approval (`ask.user` / fabricated options).
                                let cleaned_text = Self::strip_zero_width_and_trim(&text);
                                if !cleaned_text.is_empty()
                                    && matches!(
                                        ConsoleAgentRole::from_agent_key(&holder),
                                        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                                    )
                                {
                                    self.append_chat(
                                        "assistant",
                                        &cleaned_text,
                                        Some(&holder),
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
                                let _ = commit_checkpoint(
                                    &self.store,
                                    task_id,
                                    CommitCheckpointInput {
                                        outcome: "failed".into(),
                                        summary: fail_msg.clone(),
                                        turn_count: snap.turn_count + 1,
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
                                );
                                let mut fm = BTreeMap::new();
                                fm.insert("code".into(), Value::String("missing_exit_contract".into()));
                                fm.insert("message".into(), Value::String(fail_msg));
                                fm.insert("retryable".into(), Value::Bool(false));
                                let _ = self
                                    .store
                                    .append(&self.store.journal_path(task_id), "task.failed", fm);
                            }
                            break;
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
                            let final_text = text.clone();
                            let summary: String = final_text.chars().take(240).collect();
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
                                        process: Some(process_text),
                                        result: Some(final_text.clone()),
                                        key_facts: Vec::new(),
                                        artifacts: Vec::new(),
                                        file_changes: turn_file_changes.clone(),
                                    }),
                                    recovery_state: None,
                                },
                            );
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
                                    &snap,
                                    &holder,
                                    "succeeded",
                                    None,
                                    &summary,
                                );
                                if matches!(
                                    ConsoleAgentRole::from_agent_key(&holder),
                                    ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                                ) {
                                    self.append_chat(
                                        "assistant",
                                        &final_text,
                                        Some(&holder),
                                        Some(task_id),
                                        &[],
                                    );
                                }
                            }
                            break;
                        }
                        ha_operators::fsm::TurnStepDecision::ExecuteToolCalls => {
                            // Immediate Reply First Law: whenever Explicit or CEO emits visible
                            // natural-language text alongside tool calls (e.g. acknowledging the
                            // user's request and stating the plan before executing), publish it
                            // to the Session chat immediately so the user never waits in silence.
                            let cleaned_text = Self::strip_zero_width_and_trim(&text);
                            if matches!(
                                ConsoleAgentRole::from_agent_key(&holder),
                                ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                            ) && !cleaned_text.is_empty()
                            {
                                self.append_chat(
                                    "assistant",
                                    &cleaned_text,
                                    Some(&holder),
                                    Some(task_id),
                                    &[],
                                );
                            }
                            // Keep live-turn `messages` strictly append-only (matching DSH's KV-cache
                            // discipline): do not mutate or prune earlier messages mid-turn.
                            messages.push(ModelMessage {
                                role: MessageRole::Assistant,
                                content: text.clone(),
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
                                        messages,
                                        turn_file_changes,
                                        turn_tool_trace,
                                        last_failed_tool,
                                        consecutive_tool_failures,
                                        consumed_journal_len: journal_len_at_start,
                                    },
                                )
                                .await;
                            let turn_ended = batch_outcome.turn_ended;
                            messages = batch_outcome.state.messages;
                            turn_file_changes = batch_outcome.state.turn_file_changes;
                            turn_tool_trace = batch_outcome.state.turn_tool_trace;
                            last_failed_tool = batch_outcome.state.last_failed_tool;
                            consecutive_tool_failures =
                                batch_outcome.state.consecutive_tool_failures;
                            if turn_ended {
                                break;
                            }
                        }
                    }
                }
                Err(err) => {
                    self.record_provider_outcome(
                        &resolved_provider_id,
                        false,
                        0,
                        Some(&endpoint.model),
                        Some(&err.message),
                    );
                    let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                    let fb_candidate = self
                        .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                        .await
                        .ok()
                        .flatten()
                        .filter(|(_, fb_pid, _)| !tried_providers.contains(fb_pid));
                    let is_aborted = *abort_rx.borrow();
                    let error_kind = if is_aborted {
                        ha_operators::fsm::TurnErrorKind::Aborted
                    } else {
                        ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message)
                    };
                    match ha_operators::fsm::evaluate_turn_error_transition(
                        error_kind,
                        fb_candidate.is_some(),
                    ) {
                        ha_operators::fsm::TurnErrorDecision::Abort => break,
                        ha_operators::fsm::TurnErrorDecision::Failover { delay_secs } => {
                            let (fb_ep, fb_pid, fb_key) = fb_candidate.expect("checked Some");
                            tried_providers.insert(fb_pid.clone());
                            self.record_provider_failover_event(&resolved_provider_id);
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
                                    provider_id: resolved_provider_id.clone(),
                                    key_id: resolved_key_id.clone(),
                                    model: endpoint.model.clone(),
                                    task_id: Some(task_id.to_string()),
                                    agent_key: Some(holder.clone()),
                                    project_id: Some(stat_project_id.clone()),
                                    tried_providers: tried_providers.iter().cloned().collect(),
                                    request_context: Some(json!({
                                        "messageCount": messages.len(),
                                        "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                        "stepIndex": step_index,
                                        "baseUrl": endpoint.base_url,
                                    })),
                                    raw_response_tail: Vec::new(),
                                },
                            );
                            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                ts_ms: now_utc.timestamp_millis(),
                                provider_id: resolved_provider_id.clone(),
                                key_id: resolved_key_id.clone(),
                                model: endpoint.model.clone(),
                                project_id: stat_project_id.clone(),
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
                            used_failover = true;
                            let mut fm = BTreeMap::new();
                            fm.insert(
                                "fromProvider".into(),
                                Value::String(resolved_provider_id.clone()),
                            );
                            fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                            fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                            fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                            fm.insert("errorKind".into(), json!(error_kind));
                            fm.insert("error".into(), Value::String(err.message.clone()));
                            let _ = self.store.append(
                                &self.store.journal_path(task_id),
                                "provider.failover",
                                fm,
                            );
                            endpoint = fb_ep;
                            resolved_provider_id = fb_pid;
                            resolved_key_id = fb_key;
                            let failover_wait = std::time::Duration::from_secs(delay_secs);
                            tokio::select! {
                                biased;
                                _ = abort_rx.changed() => {
                                    if *abort_rx.borrow() {
                                        break;
                                    }
                                }
                                _ = tokio::time::sleep(failover_wait) => {}
                            }
                            continue;
                        }
                        ha_operators::fsm::TurnErrorDecision::FailTerminal => {
                            let err_summary = format!(
                                "Provider 执行失败（provider={} model={} kind={:?} code={}）：{}",
                                resolved_provider_id, endpoint.model, error_kind, err.code, err.message
                            );
                            let now_utc = chrono::Utc::now();
                            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                ts_ms: now_utc.timestamp_millis(),
                                provider_id: resolved_provider_id.clone(),
                                key_id: resolved_key_id.clone(),
                                model: endpoint.model.clone(),
                                project_id: stat_project_id.clone(),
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
                                &snap,
                                &holder,
                                &resolved_provider_id,
                                &resolved_key_id,
                                &endpoint.model,
                                &err.code,
                                &err_summary,
                                &turn_file_changes,
                                &tried_providers,
                                Some(json!({
                                    "messageCount": messages.len(),
                                    "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                    "stepIndex": step_index,
                                    "baseUrl": endpoint.base_url,
                                    "errorKind": error_kind,
                                })),
                            );
                            break;
                        }
                    }
                }
            }
        }
        messages
    }
}
