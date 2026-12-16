use super::*;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::fsm::{TurnOp, TurnStepCounters};
use ha_operators::subjects::s5_turn_verification::{
    resolve_checkpoint_rotation_empty_lookup, s5_checkpoint_rotation_response,
    CheckpointRotationAction, CheckpointRotationResponseRequest, StreamStepStage,
};
use ha_types::{StreamStepRoute, TurnStepRef};
use pipeline_runtime::ontology::CompositeChip;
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
        layout: &mut super::super::context::TurnLayout,
    ) -> Vec<ModelMessage> {
        let tools = &tool_policy.tools;
        let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut turn_tool_trace: Vec<String> = Vec::new();
        let mut tool_progress = Vec::new();
        let mut committed = TurnStepCounters { used_failover, ..Default::default() };
        let mut last_clock_at = std::time::Instant::now();
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;
        let mut prompt: Option<TransientPrompt> = None;
        let mut pending_rotation: Option<super::super::context::PendingCheckpointRotation> = None;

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
            let mut rotated_this_step = false;
            let mut saw_tool_calls = false;

            let entry_route = crate::subjects::s5_turn_verification::route_stream_step(
                task_id,
                turn,
                StreamStepStage::Entry {
                    is_agy_backend: crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url).is_some(),
                    agy_prepared: agy_request.is_some(),
                },
                *abort_rx.borrow(),
            )?;

            let step_flow = match entry_route.route {
                StreamStepRoute::Abort => {
                    turn.transition(TurnOp::Abort)?;
                    ControlFlow::Break(())
                }
                StreamStepRoute::AgyBranch { needs_prepare } => {
                    let (agy_prompt_mode, agy_effort) =
                        crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url)
                            .expect("AgyBranch route requires valid AGY endpoint marker");
                    if needs_prepare {
                        turn.transition(TurnOp::CompactContext)?;
                        match self.prepare_agy_context(
                            task_id, snap, holder, &resolved_provider_id, &endpoint,
                            &agy_prompt_mode, layout, &mut messages, prompt.as_ref(),
                        ) {
                            Ok(input) => agy_request = Some(input),
                            Err(reason) => {
                                turn.transition(TurnOp::Fail)?;
                                self.fail_context_preparation(task_id, &reason, &turn_file_changes);
                            }
                        }
                    }
                    if agy_request.is_some() && turn.phase != ha_operators::fsm::TurnLoopState::Failed {
                        turn.transition(TurnOp::CallModel)?;
                        let started = std::time::Instant::now();
                        match self.run_agy_stream_branch(
                            task_id, snap, holder, &endpoint, &resolved_provider_id,
                            &mut turn_file_changes, agy_request.as_ref().expect("admitted AGY request"),
                            agy_prompt_mode, agy_effort, abort_rx,
                        ).await {
                            ControlFlow::Break(()) => {
                                layout.confirm_resume(self, task_id)?;
                                self.confirm_inbox_notices(task_id, holder, &mut layout.inbox)
                                    .map_err(|err| err.to_string())?;
                                turn.transition(TurnOp::Finish)?;
                                self.clear_task_error_backoff(task_id);
                                ControlFlow::Break(())
                            }
                            ControlFlow::Continue(err) => {
                                let call_latency_ms = started.elapsed().as_millis() as u64;
                                self.handle_stream_step_model_error(
                                    task_id, snap, holder, abort_rx, tools, &messages,
                                    &mut endpoint, &mut resolved_provider_id, &mut resolved_key_id,
                                    turn, &mut tried_providers, &turn_file_changes,
                                    &stat_project_id, stat_agent_cat, stat_work_role,
                                    call_latency_ms, err,
                                ).await?
                            }
                        }
                    } else {
                        ControlFlow::Break(())
                    }
                }
                StreamStepRoute::PrepareAndCompact => {
                    turn.transition(TurnOp::CompactContext)?;
                    let step_index = turn.request_index();
                    if pending_rotation.is_none()
                        && turn.step_retries == 0
                        && step_index > 1
                        && last_clock_at.elapsed().as_secs() >= 600
                    {
                        let step_iso = chrono::Utc::now()
                            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        let anchor = ha_operators::context_op::build_step_clock_anchor(
                            snap.turn_count,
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
                    let prep_result = (|| -> Result<ModelRequest, RetryError> {
                        let reminder = prompt.as_ref().map(TransientPrompt::message);
                        match self.prepare_step_context_budget(
                            task_id,
                            snap,
                            layout,
                            &mut req,
                            reminder.as_ref(),
                            pending_rotation.as_ref().map_or(self.config.compact_keep_recent_steps, |r| r.retained_steps),
                        )? {
                            super::super::context::StepBudgetPlan::Normal { folded } => {
                                if folded || req.messages.len() != messages.len() {
                                    messages = req.messages.clone();
                                }
                                pending_rotation = None;
                                req.messages.extend(layout.resume_message().cloned());
                                req.messages.extend(reminder);
                            }
                            super::super::context::StepBudgetPlan::RotateCheckpoint(rot) => {
                                pending_rotation = Some(rot);
                            }
                        }
                        Ok(req)
                    })();
                    match prep_result {
                        Err(reason) => {
                            turn.transition(TurnOp::Fail)?;
                            self.fail_context_preparation(task_id, &reason, &turn_file_changes);
                            ControlFlow::Break(())
                        }
                        Ok(req) => {
                            let prepared_route = crate::subjects::s5_turn_verification::route_stream_step(
                                task_id,
                                turn,
                                StreamStepStage::Prepared,
                                *abort_rx.borrow(),
                            )?;
                            match prepared_route.route {
                                StreamStepRoute::Abort => {
                                    turn.transition(TurnOp::Abort)?;
                                    ControlFlow::Break(())
                                }
                                StreamStepRoute::ModelCall => {
                                    turn.transition(TurnOp::CallModel)?;
                                    if let Some(congestion_permit) = self
                                        .acquire_provider_congestion_permit(
                                            &resolved_provider_id,
                                            task_id,
                                            abort_rx,
                                        )
                                        .await
                                    {
                                        let call_started = std::time::Instant::now();
                                        let attempt_res = self
                                            .invoke_stream_attempt(&mut codec, req, abort_rx)
                                            .await;
                                        drop(congestion_permit);
                                        match attempt_res {
                                            None => {
                                                turn.transition(TurnOp::Abort)?;
                                                ControlFlow::Break(())
                                            }
                                            Some(Ok(ok_out)) => {
                                                let call_latency_ms = call_started.elapsed().as_millis() as u64;
                                                saw_tool_calls = !ok_out.2.is_empty() && pending_rotation.is_none();
                                                self.handle_stream_step_model_output(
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
                                                    layout,
                                                    &mut turn_file_changes,
                                                    &mut turn_tool_trace,
                                                    &mut tool_progress,
                                                    &mut last_failed_tool,
                                                    &mut consecutive_tool_failures,
                                                    &mut pending_rotation,
                                                    &mut rotated_this_step,
                                                    &stat_project_id,
                                                    stat_agent_cat,
                                                    stat_work_role,
                                                    call_latency_ms,
                                                    ok_out,
                                                )
                                                .await?
                                            }
                                            Some(Err(err)) => {
                                                let call_latency_ms = call_started.elapsed().as_millis() as u64;
                                                self.handle_stream_step_model_error(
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
                                                .await?
                                            }
                                        }
                                    } else {
                                        turn.transition(TurnOp::Abort)?;
                                        ControlFlow::Break(())
                                    }
                                }
                                other => {
                                    return Err(format!("unexpected prepared stream route: {other:?}"));
                                }
                            }
                        }
                    }
                }
                other => {
                    return Err(format!("unexpected entry stream route: {other:?}"));
                }
            };

            let post_route = crate::subjects::s5_turn_verification::route_stream_step(
                task_id,
                turn,
                StreamStepStage::PostStep {
                    step_ended: step_flow.is_break(),
                    has_tool_calls: saw_tool_calls,
                    rotated_checkpoint: rotated_this_step,
                },
                *abort_rx.borrow(),
            )?;
            if !post_route.continue_loop {
                if *abort_rx.borrow() && step_flow.is_continue() {
                    turn.transition(TurnOp::Abort)?;
                }
                turn.transition(TurnOp::Finalize)?;
                return Ok(());
            }
            if let StreamStepRoute::RetryBackoffOrRotate {
                reset_codec_session,
                reset_agy_request,
            } = post_route.route
            {
                if reset_codec_session {
                    codec = ha_operators::ModelCodecSession::default();
                }
                if reset_agy_request {
                    agy_request = None;
                }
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
        layout: &mut super::super::context::TurnLayout,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        turn_tool_trace: &mut Vec<String>,
        tool_progress: &mut Vec<ha_operators::fsm::turn_fsm_op::ToolExecution>,
        last_failed_tool: &mut Option<String>,
        consecutive_tool_failures: &mut u8,
        pending_rotation: &mut Option<super::super::context::PendingCheckpointRotation>,
        rotated_this_step: &mut bool,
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
        let has_valid_response = if pending_rotation.is_some() {
            !text.trim().is_empty()
        } else {
            !(tool_calls.is_empty() && text.trim().is_empty())
        };
        if has_valid_response {
            if pending_rotation.is_none() {
                layout.confirm_resume(self, task_id)?;
                self.confirm_inbox_notices(task_id, holder, &mut layout.inbox)
                    .map_err(|err| err.to_string())?;
            }
            self.clear_task_error_backoff(task_id);
            self.record_provider_congestion_success(resolved_provider_id);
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

        let mut wrote_live_output = false;
        if pending_rotation.is_none() && !reasoning.trim().is_empty() {
            let mut rm = BTreeMap::new();
            rm.insert("text".into(), Value::String(reasoning.clone()));
            rm.insert("modelTiming".into(), round_model_timing.clone());
            if let Ok(entry) = self
                .store
                .append(&self.store.journal_path(task_id), "model.reasoning", rm)
            {
                wrote_live_output = true;
                self.record_task_real_progress(
                    task_id,
                    "model.reasoning",
                    None,
                    &entry.ts,
                    Some("模型思考中"),
                );
            }
        }

        if pending_rotation.is_none() && !text.is_empty() {
            let mut tm = BTreeMap::new();
            tm.insert("text".into(), Value::String(text.clone()));
            tm.insert("modelTiming".into(), round_model_timing.clone());
            if let Ok(entry) = self
                .store
                .append(&self.store.journal_path(task_id), "model.text", tm)
            {
                wrote_live_output = true;
                self.record_task_real_progress(
                    task_id,
                    "model.text",
                    None,
                    &entry.ts,
                    Some("输出响应中"),
                );
            }
        }

        if wrote_live_output {
            let mut payload = json!({ "taskId": task_id });
            if let Some(ls) = self.snapshot_task_live_stats(task_id) {
                if let Some(ref ts) = ls.last_activity_at {
                    payload["lastActivityAt"] = Value::String(ts.clone());
                }
                payload["liveStats"] = json!(ls);
            }
            self.broadcast_update("model.text", payload);
        }

        if pending_rotation.is_some() {
            turn.tried_provider_count = tried_providers.len();
            let turn_step = TurnStepRef::new(task_id, turn.step_index)?;
            let mut action = s5_checkpoint_rotation_response().run(
                &(),
                CheckpointRotationResponseRequest {
                    turn_step,
                    counters: *turn,
                    has_summary_text: !text.trim().is_empty(),
                    aborted: *abort_rx.borrow(),
                    is_design_agent: tool_policy.is_design_agent,
                    is_ceo_emergency_pool,
                },
            )?;
            let mut failover_candidate = None;
            if action == CheckpointRotationAction::TryFailoverEmptySummary {
                let candidate = self
                    .resolve_next_fallback_endpoint_with_meta_for_task(snap, tried_providers)
                    .await?;
                let already_tried = candidate
                    .as_ref()
                    .map(|(_, pid, _)| tried_providers.contains(pid));
                action = resolve_checkpoint_rotation_empty_lookup(turn, already_tried);
                if action == CheckpointRotationAction::TryFailoverEmptySummary {
                    failover_candidate = candidate;
                }
            }
            match action {
                CheckpointRotationAction::Abort => {
                    pending_rotation.take();
                    turn.transition(TurnOp::Abort)?;
                    return Ok(ControlFlow::Break(()));
                }
                CheckpointRotationAction::TryFailoverEmptySummary => {
                    let (fb_ep, fb_pid, fb_key) =
                        failover_candidate.ok_or("missing admitted backup endpoint")?;
                    turn.transition(TurnOp::SwitchEmpty)?;
                    let fm = BTreeMap::from([
                        ("fromProvider".into(), Value::String(resolved_provider_id.clone())),
                        ("fromModel".into(), Value::String(endpoint.model.clone())),
                        ("toProvider".into(), Value::String(fb_pid.clone())),
                        ("toModel".into(), Value::String(fb_ep.model.clone())),
                        ("error".into(), Value::String("checkpoint_rotation_empty_summary".into())),
                    ]);
                    self.store
                        .append(&self.store.journal_path(task_id), "provider.failover", fm)
                        .map_err(|e| e.to_string())?;
                    tried_providers.insert(fb_pid.clone());
                    *endpoint = fb_ep;
                    *resolved_provider_id = fb_pid;
                    *resolved_key_id = fb_key;
                    self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
                    return Ok(ControlFlow::Continue(()));
                }
                CheckpointRotationAction::RetryEmptySummary {
                    next_empty_count,
                    delay_secs,
                } => {
                    turn.transition(TurnOp::Empty)?;
                    let receipt = BTreeMap::from([
                        ("attempt".into(), json!(next_empty_count)),
                        ("delaySecs".into(), json!(delay_secs)),
                        ("reason".into(), json!("checkpoint_rotation_empty_summary")),
                    ]);
                    self.store
                        .append(
                            &self.store.journal_path(task_id),
                            "task.empty_response_retry",
                            receipt,
                        )
                        .map_err(|err| err.to_string())?;
                    tokio::select! {
                        biased;
                        _ = abort_rx.wait_for(|v| *v) => return Ok(ControlFlow::Break(())),
                        _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                    }
                    return Ok(ControlFlow::Continue(()));
                }
                CheckpointRotationAction::FailTerminalEmptySummary { max_retries } => {
                    pending_rotation.take();
                    turn.transition(TurnOp::Fail)?;
                    let reason = super::super::context::context_error(
                        "context.budget.empty_handoff",
                        format!("轮内阶段总结连续 {max_retries} 次为空"),
                    );
                    self.fail_context_preparation(task_id, &reason, turn_file_changes);
                    return Ok(ControlFlow::Break(()));
                }
                CheckpointRotationAction::CommitSummary => {
                    let rot = pending_rotation
                        .take()
                        .expect("pending_rotation verified Some");
                    match self.commit_rotated_checkpoint_and_rebuild_context(
                        task_id,
                        snap,
                        holder,
                        role,
                        endpoint,
                        tools,
                        turn_file_changes,
                        rot,
                        &text,
                        prompt.as_ref(),
                    ) {
                        Ok(outcome) => {
                            use super::super::context::RotationResult;
                            match outcome {
                                RotationResult::ExpandSummary(next) => *pending_rotation = Some(next),
                                RotationResult::Published(new_messages, new_layout) => {
                                    *messages = new_messages;
                                    *layout = new_layout;
                                }
                            }
                            *rotated_this_step = true;
                            turn.transition(TurnOp::RotateCheckpoint)?;
                            return Ok(ControlFlow::Continue(()));
                        }
                        Err(reason) => {
                            turn.transition(TurnOp::Fail)?;
                            self.fail_context_preparation(task_id, &reason, turn_file_changes);
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
            }
        }

        // Only a normal model request carried the reminder. A summary or
        // transport retry must leave it pending for the next normal response.
        *prompt = None;
        let Some(output_snap) = self.store.rebuild_task_snapshot(task_id) else {
            self.report_turn_failure(task_id, "turn.snapshot_missing", "无法读取本轮任务快照，拒绝猜测输出出口。");
            return Ok(ControlFlow::Break(()));
        };
        let has_inflight_delegations = tool_calls.is_empty() && !text.trim().is_empty()
            && self.has_inflight_delegations(task_id);
        let has_pending_timer =
            tool_calls.is_empty() && !text.trim().is_empty() && self.has_pending_timer(task_id);
        let output_facts = ha_operators::fsm::object_coupling_table::OutputFacts::from_task(
            &output_snap,
            holder,
            Self::is_shared_main_session_task(&output_snap),
            has_inflight_delegations,
            has_pending_timer,
        );

        turn.tried_provider_count = tried_providers.len();
        let step_index = turn.step_index;
        let output_ctx = ha_operators::fsm::TurnModelOutputContext {
            output_facts,
            has_tool_calls: !tool_calls.is_empty(),
            has_text: !text.trim().is_empty(),
            is_ceo_emergency_pool,
        };
        use ha_operators::fsm::TurnStepDecision;
        let plan = ha_operators::fsm::evaluate_turn_model_output(turn, &output_ctx);
        let (decision, candidate) = match plan {
            TurnStepDecision::TryFailoverOnEmptyResponse => {
                let candidate = self.resolve_next_fallback_endpoint_with_meta_for_task(snap, tried_providers).await?;
                let tried = candidate.as_ref().map(|(_, pid, _)| tried_providers.contains(pid));
                (TurnStepDecision::empty_lookup_result(turn, tried), candidate)
            }
            decision => (decision, None),
        };
        turn.transition(decision.operation())?;
        if let TurnStepDecision::TryFailoverOnEmptyResponse = decision {
            let (fb_ep, fb_pid, fb_key) = candidate.ok_or("missing admitted backup endpoint")?;
            let fm = BTreeMap::from([
                ("fromProvider".into(), Value::String(resolved_provider_id.clone())),
                ("fromModel".into(), Value::String(endpoint.model.clone())),
                ("toProvider".into(), Value::String(fb_pid.clone())),
                ("toModel".into(), Value::String(fb_ep.model.clone())),
                ("error".into(), Value::String("consecutive_empty_responses".into())),
            ]);
            self.store.append(&self.store.journal_path(task_id), "provider.failover", fm)
                .map_err(|e| e.to_string())?;
            tried_providers.insert(fb_pid.clone());
            *endpoint = fb_ep;
            *resolved_provider_id = fb_pid;
            *resolved_key_id = fb_key;
            self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
            return Ok(ControlFlow::Continue(()));
        }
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
                    self.report_turn_failure(task_id, "missing_exit_contract", &issue_report);
                    self.return_failed_turn(task_id, holder, &issue_report);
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
                    self.report_turn_failure(task_id, "missing_exit_contract", &fail_msg);
                }
                ControlFlow::Break(())
            }
            ha_operators::fsm::TurnStepDecision::CompletePlainText(effect) => {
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
                self.execute_turn_output(snap, holder, effect, &text, &process_text, turn_file_changes);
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
                            progress: std::mem::take(tool_progress),
                            last_failed_tool: last_failed_tool.take(),
                            consecutive_tool_failures: *consecutive_tool_failures,
                            consumed_journal_len: layout.journal_len,
                            checkpoint_count: layout.checkpoint_count,
                            inbox: std::mem::take(&mut layout.inbox),
                        },
                    )
                    .await;
                let turn_ended = batch_outcome.turn_ended;
                layout.inbox = batch_outcome.state.inbox;
                *prompt = batch_outcome.prompt;
                *messages = batch_outcome.state.messages;
                *turn_file_changes = batch_outcome.state.turn_file_changes;
                *turn_tool_trace = batch_outcome.state.turn_tool_trace;
                *tool_progress = batch_outcome.state.progress;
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
        let plan = turn.error_plan(error_kind, err.retryable, snap.is_design_member(), *abort_rx.borrow());
        let fb_candidate = if plan.needs_backup() {
            let exclude = tried_providers.iter().cloned().collect::<Vec<_>>();
            self.resolve_next_healthy_fallback_endpoint(snap, &exclude).await?
        } else {
            None
        };
        let decision = plan.resolve(fb_candidate.is_some(), *abort_rx.borrow());
        let op = match decision {
            Decision::Abort => TurnOp::Abort,
            Decision::FailTerminal => TurnOp::Fail,
            Decision::Retry => TurnOp::Retry,
            Decision::Failover { .. } => TurnOp::Failover,
        };
        turn.transition(op)?;
        let step_index = turn.step_index;
        if matches!(decision, Decision::Retry | Decision::Failover { .. }) {
            let attempt = turn.retry_budget.used();
            let delay_ms = self.record_provider_congestion_retry_feedback(
                resolved_provider_id,
                error_kind,
                attempt,
                2_000,
                task_id,
            );
            self.record_turn_retry(task_id, attempt, delay_ms, &err)
                .map_err(|e| e.to_string())?;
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
