use super::*;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::fsm::{
    dag_next, LiveStreamStepBranch, LiveStreamStepNode, TurnOp, TurnStepCounters, LIVE_STREAM_STEP_DAG,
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
        used_failover: bool,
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
        let mut committed = TurnStepCounters { used_failover, ..Default::default() };
        let mut last_clock_at = std::time::Instant::now();
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;
        let mut prompt: Option<TransientPrompt> = None;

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

        let mut codec = ha_operators::ModelCodecSession::default();
        let mut agy_request = None;
        let result: Result<(), String> = async {
        loop {
            let mut next = committed;
            let turn = &mut next;
            let mut current = LIVE_STREAM_STEP_DAG.entry;
            let mut step_flow = ControlFlow::Continue(());
            let mut call_latency_ms: u64 = 0;
            let mut model_ok: Option<ModelAttemptSuccess> = None;
            let mut model_err: Option<RetryError> = None;
            let mut prepared = None;
            let mut reached_exit = false;

            for _ in 0..LIVE_STREAM_STEP_DAG.nodes.len() {
                let branch = match current {
                    LiveStreamStepNode::CheckAbortOrAgyBranch => 'backend: {
                        if *abort_rx.borrow() {
                            turn.transition(TurnOp::Abort)?;
                            step_flow = ControlFlow::Break(());
                            Some(LiveStreamStepBranch::Aborted)
                        } else if let Some((agy_prompt_mode, agy_effort)) =
                            crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url)
                        {
                            if agy_request.is_none() {
                                turn.transition(TurnOp::CompactContext)?;
                                let mut outgoing;
                                let rows = if let Some(input) = &prompt {
                                    outgoing = messages.clone();
                                    outgoing.push(input.message());
                                    &mut outgoing
                                } else {
                                    &mut messages
                                };
                                match self.prepare_agy_context(
                                    task_id, snap, holder, &resolved_provider_id, &endpoint,
                                    &agy_prompt_mode, &layout, rows,
                                ) {
                                    Ok(input) => agy_request = Some(input),
                                    Err(reason) => {
                                        turn.transition(TurnOp::Fail)?;
                                        self.fail_context_preparation(task_id, &reason, &turn_file_changes);
                                        step_flow = ControlFlow::Break(());
                                        break 'backend Some(LiveStreamStepBranch::HandledByAgy);
                                    }
                                }
                            }
                            turn.transition(TurnOp::CallModel)?;
                            let started = std::time::Instant::now();
                            match self.run_agy_stream_branch(
                                task_id, snap, holder, &endpoint, &resolved_provider_id,
                                &mut turn_file_changes, agy_request.as_ref().expect("admitted AGY request"),
                                agy_prompt_mode, agy_effort, abort_rx,
                            ).await {
                                ControlFlow::Break(()) => {
                                    turn.transition(TurnOp::Finish)?;
                                    self.clear_task_error_backoff(task_id);
                                    step_flow = ControlFlow::Break(());
                                    Some(LiveStreamStepBranch::HandledByAgy)
                                }
                                ControlFlow::Continue(err) => {
                                    call_latency_ms = started.elapsed().as_millis() as u64;
                                    model_err = Some(err);
                                    Some(LiveStreamStepBranch::ModelFailed)
                                }
                            }
                        } else {
                            Some(LiveStreamStepBranch::HttpStream)
                        }
                    }
                    LiveStreamStepNode::PrepareClockAndCompaction => {
                        turn.transition(TurnOp::CompactContext)?;
                        let step_index = turn.request_index();
                        if turn.retries == 0 && step_index > 1 && last_clock_at.elapsed().as_secs() >= 600 {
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
                        let prepare = async {
                            let reminder = prompt.as_ref().map(TransientPrompt::message);
                            let folded = self
                                .compact_turn_context(task_id, &resolved_provider_id, snap, &mut layout, &mut req, reminder.as_ref())
                                .await?;
                            if folded {
                                messages = req.messages.clone();
                            }
                            req.messages.extend(reminder);
                            Ok::<_, RetryError>(req)
                        };
                        let result = tokio::select! {
                            biased;
                            _ = abort_rx.wait_for(|v| *v) => None,
                            result = prepare => Some(result),
                        };
                        match result {
                            None => {
                                turn.transition(TurnOp::Abort)?;
                                step_flow = ControlFlow::Break(());
                                Some(LiveStreamStepBranch::Aborted)
                            }
                            Some(Ok(req)) => {
                                prepared = Some(req);
                                Some(LiveStreamStepBranch::Next)
                            }
                            Some(Err(reason)) => {
                                turn.transition(TurnOp::Fail)?;
                                self.fail_context_preparation(task_id, &reason, &turn_file_changes);
                                step_flow = ControlFlow::Break(());
                                Some(LiveStreamStepBranch::PreparationFailed)
                            }
                        }
                    }
                    LiveStreamStepNode::InvokeModel => {
                        turn.transition(TurnOp::CallModel)?;
                        let req = prepared.take().expect("only an admitted request reaches invoke");
                        let call_started = std::time::Instant::now();
                        match self
                            .invoke_stream_attempt(&mut codec, req, abort_rx)
                            .await
                        {
                            None => {
                                turn.transition(TurnOp::Abort)?;
                                step_flow = ControlFlow::Break(());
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
                        // Transport retries and provider switches retain the current input.
                        // A completed response can issue a fresh prompt for the next request.
                        prompt = None;
                        step_flow = self
                            .handle_stream_step_model_output(
                                task_id,
                                snap,
                                holder,
                                ws_root,
                                abort_rx,
                                tool_policy,
                                &mut messages,
                                &mut prompt,
                                &mut endpoint,
                                &mut resolved_provider_id,
                                &mut resolved_key_id,
                                turn,
                                &mut tried_providers,
                                is_ceo_emergency_pool,
                                &debug_path,
                                role,
                                journal_len_at_start,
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
                            .await?;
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
                                turn,
                                &mut tried_providers,
                                &turn_file_changes,
                                &stat_project_id,
                                stat_agent_cat,
                                stat_work_role,
                                call_latency_ms,
                                err,
                            )
                            .await?;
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
                current = dag_next(&LIVE_STREAM_STEP_DAG, current, cond)?;
            }

            if !reached_exit {
                return Err("LIVE_STREAM_STEP_DAG 未到达单步出口".into());
            }
            if step_flow.is_break() {
                turn.transition(TurnOp::Finalize)?;
                return Ok(());
            }
            if turn.phase == ha_operators::fsm::TurnLoopState::FailingOver {
                // A new provider/key owns a separate transport and resume state.
                codec = ha_operators::ModelCodecSession::default();
                agy_request = None;
            }
            committed = next;
        }
        }.await;
        if let Err(reason) = result {
            self.escalate_terminal_task_failure(
                task_id, snap, holder, &resolved_provider_id, &resolved_key_id, &endpoint.model,
                "turn.step_failed", &reason, &turn_file_changes, &tried_providers, None,
            );
        }
        messages
    }

    async fn invoke_stream_attempt(
        &self,
        codec: &mut ha_operators::ModelCodecSession,
        r: ModelRequest,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Option<Result<ModelAttemptSuccess, RetryError>> {
        let c = &self.client;
        let attempt = async {
                    let attempt_started = std::time::Instant::now();
                    let mut first_token_ms: Option<u64> = None;
                    let mut text = String::new();
                    let mut reasoning = String::new();
                    let mut calls: Vec<ToolCall> = Vec::new();
                    let mut usage: Option<ModelUsage> = None;
                    let mut err_opt: Option<RetryError> = None;
                    codec.invoke(c, &r, |evt| match evt {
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
                        Ok((
                            text,
                            reasoning,
                            calls,
                            usage,
                            attempt_duration_ms,
                            first_token_ms,
                        ))
                    }
        };
        tokio::select! {
            biased;
            _ = abort_rx.wait_for(|aborted| *aborted) => None,
            r = attempt => Some(r),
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
        prompt: &mut Option<TransientPrompt>,
        endpoint: &mut ha_types::ModelEndpointConfig,
        resolved_provider_id: &mut String,
        resolved_key_id: &mut String,
        turn: &mut TurnStepCounters,
        tried_providers: &mut std::collections::HashSet<String>,
        is_ceo_emergency_pool: bool,
        debug_path: &PathBuf,
        role: ConsoleAgentRole,
        journal_len_at_start: usize,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        turn_tool_trace: &mut Vec<String>,
        last_failed_tool: &mut Option<String>,
        consecutive_tool_failures: &mut u8,
        stat_project_id: &str,
        stat_agent_cat: &str,
        stat_work_role: &str,
        call_latency_ms: u64,
        ok_out: ModelAttemptSuccess,
    ) -> Result<ControlFlow<()>, String> {
        let (text, reasoning, tool_calls, usage, model_duration_ms, first_token_ms) = ok_out;
        let tools = &tool_policy.tools;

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
            self.clear_task_error_backoff(task_id);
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

        turn.tried_provider_count = tried_providers.len();
        let step_index = turn.step_index;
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
        let mut decision = ha_operators::fsm::evaluate_turn_model_output(turn, &output_ctx);

        if matches!(
            decision,
            ha_operators::fsm::TurnStepDecision::TryFailoverOnEmptyResponse
        ) {
            if let Some((fb_ep, fb_pid, fb_key)) = self
                .resolve_next_fallback_endpoint_with_meta_for_task(snap, tried_providers)
                .await?
            {
                if tried_providers.insert(fb_pid.clone()) {
                    turn.transition(decision.operation())?;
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
                    self.store.append(&self.store.journal_path(task_id), "provider.failover", fm)
                        .map_err(|e| e.to_string())?;
                    *endpoint = fb_ep;
                    *resolved_provider_id = fb_pid;
                    *resolved_key_id = fb_key;
                    self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
                    return Ok(ControlFlow::Continue(()));
                }
            }
            decision = ha_operators::fsm::evaluate_empty_response_retry(turn);
        }

        turn.transition(decision.operation())?;
        if let ha_operators::fsm::TurnStepDecision::RetryEmptyResponse { next_empty_count, delay_secs, .. } = decision {
            let receipt = BTreeMap::from([
                ("attempt".into(), json!(next_empty_count)),
                ("delaySecs".into(), json!(delay_secs)),
                ("reason".into(), json!("upstream_empty_response")),
            ]);
            self.store.append(&self.store.journal_path(task_id), "task.empty_response_retry", receipt)
                .map_err(|err| err.to_string())?;
        }
        let flow = async {
        match decision {
            ha_operators::fsm::TurnStepDecision::TryFailoverOnEmptyResponse => {
                unreachable!("handled above")
            }
            ha_operators::fsm::TurnStepDecision::RetryEmptyResponse {
                delay_secs,
                append_nudge,
                nudge_text,
                ..
            } => {
                tokio::select! {
                    biased;
                    _ = abort_rx.wait_for(|v| *v) => return ControlFlow::Break(()),
                    _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                }
                if append_nudge {
                    *prompt = Some(TransientPrompt::EmptyResponse(nudge_text));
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
                *prompt = Some(TransientPrompt::ExitContract(nudge_text));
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
                *prompt = batch_outcome.prompt;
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
        }.await;
        let aborted = *abort_rx.borrow();
        turn.after_output(flow.is_break(), aborted)?;
        Ok(if aborted { ControlFlow::Break(()) } else { flow })
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_stream_step_model_error(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        abort_rx: &mut watch::Receiver<bool>,
        tools: &[ha_types::ToolDefinition],
        messages: &[ModelMessage],
        endpoint: &mut ha_types::ModelEndpointConfig,
        resolved_provider_id: &mut String,
        resolved_key_id: &mut String,
        turn: &mut TurnStepCounters,
        tried_providers: &mut std::collections::HashSet<String>,
        turn_file_changes: &[FileChangeRecord],
        stat_project_id: &str,
        stat_agent_cat: &str,
        stat_work_role: &str,
        call_latency_ms: u64,
        err: RetryError,
    ) -> Result<ControlFlow<()>, String> {
        use ha_operators::fsm::TurnErrorDecision as Decision;
        let error_kind = ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message);
        let decide = |available| turn.error_decision(error_kind, err.retryable, snap.is_design_member(), available);
        let fb_candidate = if !*abort_rx.borrow() && matches!(decide(true), Decision::Failover { .. }) {
            let exclude = tried_providers.iter().cloned().collect::<Vec<_>>();
            self.resolve_next_healthy_fallback_endpoint(snap, &exclude).await?
        } else {
            None
        };
        let decision = if *abort_rx.borrow() { Decision::Abort } else { decide(fb_candidate.is_some()) };
        let op = match decision {
            Decision::Abort => TurnOp::Abort,
            Decision::FailTerminal => TurnOp::Fail,
            Decision::Retry => TurnOp::Retry,
            Decision::Failover { .. } => TurnOp::Failover,
        };
        turn.transition(op)?;
        let step_index = turn.step_index;
        if matches!(decision, Decision::Retry | Decision::Failover { .. }) {
            use ha_operators::retry_op::{retry_delay_ms, MAX_TRANSIENT_RETRIES};
            let delay_ms = retry_delay_ms(turn.retries, 2_000);
            let mut receipt = BTreeMap::from([
                ("attempt".to_string(), json!(turn.retries)),
                ("maxRetries".into(), json!(MAX_TRANSIENT_RETRIES)),
                ("delayMs".into(), json!(delay_ms)),
                ("errorCode".into(), json!(err.code)),
                ("errorKind".into(), json!(error_kind)),
                ("error".into(), json!(err.message)),
            ]);
            self.store.append(&self.store.journal_path(task_id), "task.retry", receipt.clone())
                .map_err(|e| e.to_string())?;
            receipt.insert("taskId".into(), json!(task_id));
            self.broadcast_update("task.retry", json!(receipt));
            tokio::select! {
                biased;
                _ = abort_rx.wait_for(|aborted| *aborted) => {
                    turn.transition(TurnOp::Abort)?;
                    return Ok(ControlFlow::Break(()));
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {}
            }
        }
        if matches!(decision, Decision::FailTerminal | Decision::Failover { .. }) {
            self.record_provider_outcome(resolved_provider_id, false, call_latency_ms, Some(&endpoint.model), Some(&err.message));
        }
        Ok(match decision {
            Decision::Abort => ControlFlow::Break(()),
            Decision::Retry => ControlFlow::Continue(()),
            Decision::Failover { .. } => {
                let (fb_ep, fb_pid, fb_key) = fb_candidate.expect("checked Some");
                tried_providers.insert(fb_pid.clone());
                self.record_provider_failover_event(resolved_provider_id);
                let now_utc = chrono::Utc::now();
                let sample = ha_operators::error_sample_op::save_error_sample(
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
                        project_id: Some(stat_project_id.to_string()),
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
                let mut fm = BTreeMap::new();
                fm.insert(
                    "fromProvider".into(),
                    Value::String(resolved_provider_id.clone()),
                );
                fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                fm.insert("errorKind".into(), json!(error_kind));
                if let Some(path) = sample {
                    fm.insert("errorSamplePath".into(), json!(path));
                }
                fm.insert("error".into(), Value::String(err.message.clone()));
                self.store.append(&self.store.journal_path(task_id), "provider.failover", fm)
                    .map_err(|e| e.to_string())?;
                *endpoint = fb_ep;
                *resolved_provider_id = fb_pid;
                *resolved_key_id = fb_key;
                self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
                ControlFlow::Continue(())
            }
            Decision::FailTerminal => {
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
        })
    }
}
