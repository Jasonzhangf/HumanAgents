// @evolution:slow-bedrock
use std::sync::Arc;
use super::*;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::fsm::{TurnOp, TurnStepCounters, TurnStepDecision};
use ha_operators::subjects::s5_stream_step_adjudicator::{
    build_empty_response_failover_journal_pure, build_empty_response_retry_journal_pure,
    is_user_facing_holder_key_pure,
    resolve_stream_stat_project_id_pure, s5_stream_attempt_adjudicator,
    s5_stream_step_error_adjudicator, s5_stream_step_output_adjudicator,
    PostDecisionOutputActionPlan, StreamAttemptEventFold, StreamAttemptSettlementContext,
    StreamAttemptSettlementOutcome, StreamAttemptSettlementRequest, StreamErrorFollowUpPlan,
    StreamStepErrorContext, StreamStepErrorRequest, StreamStepOutputContext,
    StreamStepOutputRequest, DEFAULT_STREAM_STEP_POLICY_TABLE,
};
use ha_operators::subjects::s5_turn_verification::{
    resolve_checkpoint_rotation_empty_lookup, s5_checkpoint_rotation_response,
    CheckpointRotationAction, CheckpointRotationResponseRequest, StreamStepStage,
    DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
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
    Option<String>,
);

fn restore_messages_for_paused_auto_summary(
    req_messages: &mut Vec<ModelMessage>,
    pre_budget_messages: Option<Vec<ModelMessage>>,
    original_messages: &[ModelMessage],
    resume_message: Option<&ModelMessage>,
    boot_recovery_message: Option<&ModelMessage>,
    reminder: Option<ModelMessage>,
) {
    *req_messages = pre_budget_messages.unwrap_or_else(|| original_messages.to_vec());
    req_messages.extend(resume_message.cloned());
    req_messages.extend(boot_recovery_message.cloned());
    req_messages.extend(reminder);
}

impl KernelRuntime {
    pub(super) async fn run_stream_loop(
        self: &Arc<Self>,
        (task_id, snap, holder, ws_root, role): (&str, &TaskSnapshot, &String, &PathBuf, ConsoleAgentRole),
        abort_rx: &mut watch::Receiver<bool>,
        (mut messages, tool_policy, layout, initial_prompt): (
            Vec<ModelMessage>,
            &ha_operators::fsm::TurnToolPolicy,
            &mut super::super::context::TurnLayout,
            Option<TransientPrompt>,
        ),
        (mut endpoint, mut resolved_provider_id, mut resolved_key_id, used_failover, mut tried_providers, is_ceo_emergency_pool): (
            ha_types::ModelEndpointConfig,
            String,
            String,
            bool,
            std::collections::HashSet<String>,
            bool,
        ),
        (mut cache_key, session_id, conversation_id, debug_path): (
            Option<String>,
            Option<String>,
            Option<String>,
            PathBuf,
        ),
    ) -> Vec<ModelMessage> {
        let tools = &tool_policy.tools;
        let cached_tool_tokens = ha_operators::context_op::budget::tool_tokens(tools);
        let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut turn_tool_calls_used: usize = 0;
        let mut turn_tool_trace: Vec<String> = Vec::new();
        let mut committed = TurnStepCounters { used_failover, ..Default::default() };
        let _turn_started_at = std::time::Instant::now();
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;
        let mut repeat_tool_chain = ha_operators::fsm::RepeatToolChain::default();
        let mut readonly_exploration_state = ha_operators::fsm::ReadonlyExplorationState::default();
        let mut unsaved_progress_state = ha_operators::fsm::UnsavedProgressPacingState::default();
        let mut resource_ledger = super::super::tool_exec::IncrementalResourceLedger::default();
        let mut compaction_pressure_state = ha_operators::fsm::CompactionPressureState::default();
        let mut tool_fold_cache_state = super::super::tool_fold::ToolFoldCacheAnchorState::default();
        let mut allow_fallback_usage_calibration = messages
            .get(layout.frozen_len..)
            .is_some_and(|live| live.iter().any(|m| m.role == MessageRole::Assistant));
        let mut has_warmed_step = tool_fold_cache_state.anchor_count() > 0;
        let mut has_active_transient_retry = false;
        let mut force_rotate_next_step = false;
        let mut truncation_retries_used: u8 = 0;
        let mut active_snap = snap.clone();
        let mut seen_routing_epoch = self.provider_routing_epoch();
        let mut last_output_cap_fit = ha_operators::fsm::OutputCapFitDecision {
            effective_max_tokens: endpoint.max_tokens,
            was_reduced: false,
        };
        let mut prompt: Option<TransientPrompt> = initial_prompt;
        let mut pending_rotation: Option<super::super::context::PendingCheckpointRotation> = None;
        let mut active_atomic_save: Option<Arc<crate::PendingAtomicCheckpointSave>> = None;
        let role_can_chat = ha_operators::fsm::lookup_role_policy_for_key(
            holder,
            snap.policy_subagent_role(),
            snap.is_design_member(),
        )
        .can_emit_user_chat;
        let mut unanswered_human_steps: Option<u8> =
            (role_can_chat && snap.last_input_is_human_origin).then_some(0);

        let (stat_agent_cat, stat_work_role) =
            crate::stats::classify_task_agent_and_role(holder, snap);
        let stat_project_id =
            resolve_stream_stat_project_id_pure(holder, snap.project_id.as_deref());
        let force_global_static_scope =
            ha_operators::memory_lifecycle_op::lookup_memory_persona_role_policy(role)
                .force_global_static_prefix_and_cache_slot;
        let slot_project_scope = if force_global_static_scope {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            snap.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        };
        let slot_role_tag = ha_config::prompt_profile(role, snap.policy_subagent_role()).id;

        let mut codec = self.seed_codec_session_for_endpoint(
            &endpoint,
            cache_key.as_deref(),
            session_id.as_deref(),
        );
        let mut backend_request: Option<(&'static str, crate::plugins::PreparedExecutionRequest)> = None;
        let result: Result<(), String> = async {
            loop {
                let live_routing_epoch = self.provider_routing_epoch();
                if live_routing_epoch != seen_routing_epoch {
                    seen_routing_epoch = live_routing_epoch;
                    if let Some(fresh_snap) = self.read_scheduler().tasks.get(task_id).cloned() {
                        active_snap = (*fresh_snap).clone();
                    }
                    if let Ok((next_ep, next_pid, next_key)) =
                        crate::provider_router::resolve_live_task_endpoint_via_chip(self, &active_snap).await
                    {
                        let changed = next_ep.base_url != endpoint.base_url
                            || next_ep.api_key != endpoint.api_key
                            || next_ep.model != endpoint.model
                            || next_ep.protocol != endpoint.protocol
                            || next_ep.reasoning_effort != endpoint.reasoning_effort
                            || next_pid != resolved_provider_id
                            || next_key != resolved_key_id;
                        if changed {
                            let prev_pid = resolved_provider_id.clone();
                            let prev_model = endpoint.model.clone();
                            self.invalidate_sticky_turn_state(
                                &endpoint,
                                cache_key.as_deref(),
                                session_id.as_deref(),
                            );
                            endpoint = next_ep;
                            resolved_provider_id = next_pid;
                            resolved_key_id = next_key;
                            committed.used_failover = false;
                            tried_providers.clear();
                            tried_providers.insert(resolved_provider_id.clone());
                            codec = self.seed_codec_session_for_endpoint(
                                &endpoint,
                                cache_key.as_deref(),
                                session_id.as_deref(),
                            );
                            backend_request = None;
                            compaction_pressure_state = ha_operators::fsm::update_compaction_pressure_state(
                                compaction_pressure_state,
                                ha_operators::fsm::CompactionPressureEvent::ModelChanged,
                            );
                            self.note_task_live_endpoint(task_id, &resolved_provider_id, &endpoint.model);
                            self.broadcast_update(
                                "task.updated",
                                json!({
                                    "taskId": task_id,
                                    "providerId": resolved_provider_id,
                                    "model": endpoint.model,
                                    "previousProviderId": prev_pid,
                                    "previousModel": prev_model,
                                    "reason": "live_routing_epoch_switch",
                                }),
                            );
                        }
                    }
                }
                let snap = &active_snap;
                let step_start_provider_id = resolved_provider_id.clone();
                let mut next = committed;
                let turn = &mut next;
                let mut rotated_this_step = false;
                let mut saw_tool_calls = false;

                let resolved_backend = self.resolve_execution_backend(&endpoint.base_url);
                let backend_prepared = resolved_backend
                    .as_ref()
                    .zip(backend_request.as_ref())
                    .is_some_and(|(resolved, (prepared_id, _))| *prepared_id == resolved.id);

                let entry_route = route_stream_step(
                    task_id,
                    turn,
                    StreamStepStage::Entry {
                        has_external_backend: resolved_backend.is_some(),
                        backend_prepared,
                    },
                    *abort_rx.borrow(),
                )?;

                let step_flow = match entry_route.route() {
                    StreamStepRoute::Abort => {
                        turn.transition(TurnOp::Abort)?;
                        ControlFlow::Break(())
                    }
                    StreamStepRoute::ExternalBackend { needs_prepare } => {
                        let resolved = resolved_backend
                            .expect("ExternalBackend route requires a registered ExecutionBackend");
                        if needs_prepare {
                            turn.transition(TurnOp::CompactContext)?;
                            match resolved.plugin.prepare_turn(
                                self,
                                crate::plugins::ExecutionContextPrepArgs {
                                    task_id,
                                    snap,
                                    holder,
                                    provider: &resolved_provider_id,
                                    endpoint: &endpoint,
                                    mode: &resolved.prompt_mode,
                                    role,
                                    tools,
                                    layout,
                                    messages: &mut messages,
                                    prompt: prompt.as_ref(),
                                },
                            ) {
                                Ok(input) => backend_request = Some((resolved.id, input)),
                                Err(reason) => {
                                    turn.transition(TurnOp::Fail)?;
                                    self.fail_context_preparation(task_id, &reason, &turn_file_changes);
                                }
                            }
                        }
                        if let Some((_, req)) = backend_request
                            .as_ref()
                            .filter(|_| turn.phase != ha_operators::fsm::TurnLoopState::Failed)
                        {
                            turn.transition(TurnOp::CallModel)?;
                            self.emit_task_retry_resumed_if_needed(
                                task_id,
                                &mut has_active_transient_retry,
                                &resolved_provider_id,
                                &endpoint.model,
                            );
                            let started = std::time::Instant::now();
                            match resolved
                                .plugin
                                .stream_step(
                                    self,
                                    crate::plugins::ExecutionStreamStepArgs {
                                        task_id,
                                        snap,
                                        holder,
                                        endpoint: &endpoint,
                                        resolved_provider_id: &resolved_provider_id,
                                        turn_file_changes: &mut turn_file_changes,
                                        prepared_request: req.as_ref(),
                                        prompt_mode: resolved.prompt_mode,
                                        effort: resolved.effort,
                                        abort_rx,
                                    },
                                )
                                .await
                            {
                                ControlFlow::Break(()) => {
                                    self.confirm_turn_resume(task_id, layout)?;
                                    self.confirm_inbox_notices(task_id, holder, &mut layout.inbox)
                                        .map_err(|err| err.to_string())?;
                                    turn.transition(TurnOp::Finish)?;
                                    self.clear_task_error_backoff(task_id);
                                    ControlFlow::Break(())
                                }
                                ControlFlow::Continue(err) => {
                                    let call_latency_ms = started.elapsed().as_millis() as u64;
                                    self.handle_stream_step_model_error(
                                        (task_id, snap, holder),
                                        (abort_rx, tools, &messages, &turn_file_changes),
                                        (&mut endpoint, &mut resolved_provider_id, &mut resolved_key_id, turn, &mut tried_providers, cache_key.as_deref(), session_id.as_deref()),
                                        (stat_project_id.as_str(), stat_agent_cat, stat_work_role, call_latency_ms, false),
                                        err,
                                    ).await?
                                }
                            }
                        } else {
                            ControlFlow::Break(())
                        }
                    }
                    StreamStepRoute::PrepareAndCompact => {
                        turn.transition(TurnOp::CompactContext)?;
                        let mut req = ModelRequest {
                            endpoint: endpoint.clone(),
                            messages: messages.clone(),
                            tools: tools.clone(),
                            stream: true,
                            cache_key: cache_key.clone(),
                            session_id: session_id.clone(),
                            conversation_id: conversation_id.clone(),
                        };
                        let prep_result = (|| -> Result<ModelRequest, RetryError> {
                            let reminder = prompt.as_ref().map(TransientPrompt::message);
                            let mut force_rotate = std::mem::take(&mut force_rotate_next_step);
                            let defer_for_steering = force_rotate
                                && active_atomic_save
                                    .as_ref()
                                    .is_some_and(|s| s.defer_on_steering)
                                && self.has_unseen_human_steering_after(
                                    task_id,
                                    layout.input_scan_seq,
                                    layout.inbox.task_input_seq,
                                );
                            if defer_for_steering {
                                force_rotate = false;
                                force_rotate_next_step = true;
                            }
                            let atomic_prompt_owned = if force_rotate {
                                active_atomic_save.as_ref().map(|save| {
                                    let entries = if KernelRuntime::is_shared_main_session_task(snap) {
                                        self.store.replay(&self.store.journal_path(task_id))
                                    } else {
                                        Vec::new()
                                    };
                                    let proj = super::super::context::project_shared_main_session_directive(
                                        snap, &entries, false,
                                    );
                                    let active_root =
                                        ha_operators::goal_patch_op::resolve_active_round_root_goal(
                                            &snap.directive,
                                            &entries,
                                            proj.last_close_seq,
                                        );
                                    let root_for_fold = if !active_root.is_empty() {
                                        active_root.as_str()
                                    } else {
                                        &snap.directive
                                    };
                                    let (patches_for_fold, active_seq_for_fold) = proj
                                        .goal_patches_override
                                        .as_ref()
                                        .map(|(p, seq)| (p.as_slice(), *seq))
                                        .unwrap_or((snap.goal_patches.as_slice(), snap.active_goal_patch_seq));
                                    ha_operators::context_op::build_atomic_checkpoint_save_instruction(
                                        &ha_operators::goal_patch_op::format_folded_directive(
                                            root_for_fold,
                                            patches_for_fold,
                                            active_seq_for_fold,
                                        ),
                                        &layout.latest_instruction,
                                        &snap.checkpoints,
                                        save.reason.as_deref(),
                                        save.title_hint.as_deref(),
                                        save.next_goal_hint.as_deref(),
                                    )
                                })
                            } else {
                                None
                            };
                            let fallback_server_tokens =
                                ha_operators::fsm::turn_step_decision_op::evaluate_should_read_server_usage_tokens(
                                    allow_fallback_usage_calibration,
                                    req.messages.len() > layout.frozen_len,
                                )
                                .then(|| {
                                    self.latest_task_usage_input_tokens(task_id, holder)
                                        .map(|v| v as usize)
                                })
                                .flatten();
                            let calibrated_extra_tokens = tool_fold_cache_state
                                .calibrated_extra_tokens(
                                    cached_tool_tokens,
                                    &req.messages,
                                    fallback_server_tokens,
                                );
                            let pause_auto_summary = ha_operators::fsm::evaluate_compaction_pressure_backoff(
                                &compaction_pressure_state,
                            ) == ha_operators::fsm::CompactionPressureDisposition::PauseAutoSummary;
                            let should_snapshot_pre_budget =
                                ha_operators::fsm::turn_step_decision_op::evaluate_turn_step_budget_outcome(
                                    false,
                                    pause_auto_summary,
                                    force_rotate,
                                    false,
                                )
                                .action
                                    == ha_operators::fsm::turn_step_decision_op::TurnStepBudgetAction::PausedAutoSummaryRestore;
                            let pre_budget_messages = should_snapshot_pre_budget
                                .then(|| req.messages.clone());
                            let (budget_plan, saw_human_input) =
                                self.prepare_step_context_budget_calibrated_with_steering(
                                    task_id,
                                    snap,
                                    layout,
                                    &mut req,
                                    reminder.as_ref(),
                                    ha_operators::subjects::s5_turn_context_plan::StepContextBudgetRequest {
                                        checkpoint_interval_steps: self.config.checkpoint_interval_steps,
                                        keep_recent_steps: pending_rotation
                                            .as_ref()
                                            .map_or(self.config.compact_keep_recent_steps, |r| r.retained_steps),
                                        force_rotate,
                                    },
                                    atomic_prompt_owned.as_deref(),
                                    calibrated_extra_tokens,
                                    defer_for_steering,
                                )?;
                            if ha_operators::fsm::turn_step_decision_op::evaluate_should_reset_unanswered_human_steps(
                                role_can_chat,
                                saw_human_input,
                            ) {
                                unanswered_human_steps = Some(0);
                            }
                            let is_normal_plan = matches!(
                                budget_plan,
                                super::super::context::StepBudgetPlan::Normal { .. }
                            );
                            let budget_disposition =
                                ha_operators::fsm::turn_step_decision_op::evaluate_turn_step_budget_outcome(
                                    is_normal_plan,
                                    pause_auto_summary,
                                    force_rotate,
                                    force_rotate_next_step,
                                );
                            match budget_disposition.action {
                                ha_operators::fsm::turn_step_decision_op::TurnStepBudgetAction::NormalSend => {
                                    let folded = matches!(
                                        budget_plan,
                                        super::super::context::StepBudgetPlan::Normal { folded: true }
                                    );
                                    if folded || req.messages.len() != messages.len() {
                                        messages = req.messages.clone();
                                    }
                                    pending_rotation = None;
                                    if budget_disposition.clear_active_atomic_save {
                                        active_atomic_save = None;
                                    }
                                    req.messages.extend(layout.resume_message().cloned());
                                    req.messages.extend(layout.boot_recovery_message().cloned());
                                    req.messages.extend(reminder);
                                }
                                ha_operators::fsm::turn_step_decision_op::TurnStepBudgetAction::PausedAutoSummaryRestore => {
                                    if let super::super::context::StepBudgetPlan::RotateCheckpoint(rot) = budget_plan {
                                        let compaction_messages = req.messages.clone();
                                        restore_messages_for_paused_auto_summary(
                                            &mut req.messages,
                                            pre_budget_messages,
                                            &messages,
                                            layout.resume_message(),
                                            layout.boot_recovery_message(),
                                            reminder,
                                        );
                                        let restored_est = ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(
                                            cached_tool_tokens,
                                            &req.messages,
                                            None,
                                        )
                                        .unwrap_or(cached_tool_tokens)
                                        .saturating_add(calibrated_extra_tokens);
                                        let hard_input_ceiling = self
                                            .config
                                            .context_window_tokens
                                            .saturating_sub(
                                                self.bedrock_tunables().context.output_reserve_tokens,
                                            );
                                        if hard_input_ceiling > 0 && restored_est >= hard_input_ceiling {
                                            // Never allow PauseAutoSummary to overflow hard model window limit.
                                            req.messages = compaction_messages;
                                            pending_rotation = Some(rot);
                                        } else {
                                            pending_rotation = None;
                                        }
                                    }
                                }
                                ha_operators::fsm::turn_step_decision_op::TurnStepBudgetAction::ExecuteRotation => {
                                    if let super::super::context::StepBudgetPlan::RotateCheckpoint(rot) = budget_plan {
                                        pending_rotation = Some(rot);
                                    }
                                }
                            }
                            if pending_rotation.is_none() {
                                let req_tool_tokens = if req.tools.len() == tools.len() {
                                    cached_tool_tokens
                                } else {
                                    ha_operators::context_op::budget::tool_tokens(&req.tools)
                                };
                                let est_input = ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(
                                    req_tool_tokens,
                                    &req.messages,
                                    None,
                                )
                                .unwrap_or(req_tool_tokens)
                                .saturating_add(calibrated_extra_tokens);
                                let turn_loop_tunables = self.bedrock_tunables().turn_loop;
                                let fit = ha_operators::fsm::output_cap_policy_op::evaluate_fitted_output_cap_with_tunables(
                                    self.config.context_window_tokens,
                                    est_input,
                                    req.endpoint.max_tokens,
                                    turn_loop_tunables.min_fitted_output_tokens as u64,
                                    turn_loop_tunables.output_cap_safety_margin_tokens,
                                );
                                last_output_cap_fit = fit;
                                req.endpoint.max_tokens = fit.effective_max_tokens;
                            }
                            Ok(req)
                        })();
                        match prep_result {
                            Err(reason) => {
                                let ev = if reason.code == "context.budget.summary_too_large" {
                                    ha_operators::fsm::CompactionPressureEvent::FailedTooLarge
                                } else {
                                    ha_operators::fsm::CompactionPressureEvent::FailedOther
                                };
                                compaction_pressure_state = ha_operators::fsm::update_compaction_pressure_state(
                                    compaction_pressure_state,
                                    ev,
                                );
                                turn.transition(TurnOp::Fail)?;
                                self.fail_context_preparation(task_id, &reason, &turn_file_changes);
                                ControlFlow::Break(())
                            }
                            Ok(mut req) => {
                                let prepared_route = route_stream_step(
                                    task_id, turn, StreamStepStage::Prepared, *abort_rx.borrow(),
                                )?;
                                match prepared_route.route() {
                                    StreamStepRoute::Abort => {
                                        turn.transition(TurnOp::Abort)?;
                                        ControlFlow::Break(())
                                    }
                                    StreamStepRoute::ModelCall => {
                                        turn.transition(TurnOp::CallModel)?;
                                        let warmup_guard = self
                                            .acquire_prefix_warmup_gate(
                                                crate::provider_health::PrefixWarmupGateRequest {
                                                    provider_id: &resolved_provider_id,
                                                    model: &endpoint.model,
                                                    project_scope: slot_project_scope,
                                                    role_tag: slot_role_tag,
                                                    task_id,
                                                    is_first_step: !has_warmed_step,
                                                    is_concurrent_subagent: snap.subagent_role.is_some(),
                                                },
                                                abort_rx,
                                            )
                                            .await;
                                        if let Some(mut warmup_guard) = warmup_guard {
                                        if let Some(permit) = self
                                            .acquire_provider_congestion_permit(&resolved_provider_id, task_id, abort_rx)
                                            .await
                                        {
                                            let req_ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                                            self.record_task_execution_activity(
                                                task_id,
                                                "model.request",
                                                &req_ts,
                                                Some(&format!("请求模型推理（{}）", endpoint.model)),
                                            );
                                            self.emit_task_retry_resumed_if_needed(
                                                task_id,
                                                &mut has_active_transient_retry,
                                                &resolved_provider_id,
                                                &endpoint.model,
                                            );
                                            let renew_ms =
                                                chrono::Utc::now().timestamp_millis().max(0) as u64;
                                            let receipt = self
                                                .cache_slot_pool
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .acquire_or_renew(
                                                    task_id,
                                                    slot_project_scope,
                                                    slot_role_tag,
                                                    renew_ms,
                                                );
                                            if cache_key.as_deref() != Some(receipt.cache_key.as_str()) {
                                                cache_key = Some(receipt.cache_key);
                                                req.cache_key = cache_key.clone();
                                                codec = self.seed_codec_session_for_endpoint(
                                                    &req.endpoint,
                                                    cache_key.as_deref(),
                                                    session_id.as_deref(),
                                                );
                                            }
                                            let attempt_sticky_key = sticky_turn_key_for_attempt(
                                                &req.endpoint,
                                                req.cache_key.as_deref(),
                                                req.session_id.as_deref(),
                                            );
                                            let attempt_ttl_ms =
                                                ha_operators::cache_slot_op::sticky_turn_state_ttl_ms(
                                                    req.endpoint.prompt_cache_retention.as_deref(),
                                                );
                                            let sent_sticky_turn_state = codec.turn_state().is_some();
                                            let sent_msg_len = messages.len();
                                            let transient_tail_tokens = if req.messages.len() > sent_msg_len {
                                                ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(
                                                    0,
                                                    &req.messages[sent_msg_len..],
                                                    None,
                                                )
                                                .unwrap_or(0)
                                            } else {
                                                0
                                            };
                                            let call_started = std::time::Instant::now();
                                            let attempt_res = self.invoke_stream_attempt(task_id, &mut codec, req, abort_rx).await;
                                            drop(permit);
                                            if matches!(attempt_res, Some(Ok(_))) {
                                                has_warmed_step = true;
                                                warmup_guard.mark_warmed();
                                            }
                                            drop(warmup_guard);
                                            if let (Some(key), Some(action)) =
                                                (attempt_sticky_key, codec.last_turn_state_action())
                                            {
                                                let now_ms = chrono::Utc::now()
                                                    .timestamp_millis()
                                                    .max(0)
                                                    as u64;
                                                self.sticky_turn_states
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .apply_action(
                                                        key,
                                                        action,
                                                        codec.turn_state_update(),
                                                        attempt_ttl_ms,
                                                        now_ms,
                                                    );
                                            }
                                            let call_latency_ms = call_started.elapsed().as_millis() as u64;
                                            match attempt_res {
                                                None => {
                                                    turn.transition(TurnOp::Abort)?;
                                                    ControlFlow::Break(())
                                                }
                                                Some(Ok(ok_out)) => {
                                                    let finish_reason = ok_out.6.as_deref();
                                                    let has_compactable = messages.len() > layout.frozen_len;
                                                    if ha_operators::fsm::evaluate_truncation_recovery(
                                                        ha_operators::fsm::TruncationRecoveryFacts {
                                                            was_cap_reduced: last_output_cap_fit.was_reduced,
                                                            is_max_tokens_finish: ha_operators::fsm::is_max_tokens_finish_reason(finish_reason),
                                                            is_pending_rotation: pending_rotation.is_some(),
                                                            retries_used: truncation_retries_used,
                                                            has_compactable_history: has_compactable,
                                                        },
                                                    ) == ha_operators::fsm::TruncationRecoveryAction::DiscardCompactAndRetry
                                                    {
                                                        truncation_retries_used = truncation_retries_used.saturating_add(1);
                                                        let rec = BTreeMap::from([
                                                            ("configuredMaxTokens".into(), json!(endpoint.max_tokens)),
                                                            ("effectiveMaxTokens".into(), json!(last_output_cap_fit.effective_max_tokens)),
                                                            ("finishReason".into(), json!(finish_reason.unwrap_or(""))),
                                                            ("retryAttempt".into(), json!(truncation_retries_used)),
                                                        ]);
                                                        if let Err(err) = self.store.append(
                                                            &self.store.journal_path(task_id),
                                                            "model.output_truncated_retry",
                                                            rec,
                                                        ) {
                                                            return Err(format!("append model.output_truncated_retry failed: {err}"));
                                                        }
                                                        force_rotate_next_step = true;
                                                        turn.transition(TurnOp::CompactContext)?;
                                                        ControlFlow::Continue(())
                                                    } else {
                                                        if pending_rotation.is_none() {
                                                            if let Some(in_tok) = ok_out
                                                                .3
                                                                .as_ref()
                                                                .and_then(|u| u.input_tokens)
                                                            {
                                                                tool_fold_cache_state
                                                                    .record_server_usage(
                                                                        sent_msg_len,
                                                                        (in_tok as usize)
                                                                            .saturating_sub(
                                                                                transient_tail_tokens,
                                                                            ),
                                                                    );
                                                            }
                                                        }
                                                        saw_tool_calls = !ok_out.2.is_empty() && pending_rotation.is_none();
                                                        let prev_provider = resolved_provider_id.clone();
                                                        let flow = self.handle_stream_step_model_output(
                                                            (task_id, snap, holder, ws_root, debug_path.as_path(), role),
                                                            (abort_rx, tool_policy, &mut messages, &mut prompt, layout),
                                                            (&mut endpoint, &mut resolved_provider_id, &mut resolved_key_id, turn, &mut tried_providers, is_ceo_emergency_pool, cache_key.as_deref(), session_id.as_deref()),
                                                            (&mut turn_file_changes, &mut turn_tool_calls_used, &mut turn_tool_trace, &mut last_failed_tool, &mut consecutive_tool_failures, &mut repeat_tool_chain, &mut readonly_exploration_state, &mut unsaved_progress_state, &mut resource_ledger, &mut compaction_pressure_state, &mut tool_fold_cache_state, &mut pending_rotation, &mut rotated_this_step),
                                                            (&mut active_atomic_save, &mut force_rotate_next_step, &mut unanswered_human_steps),
                                                            (stat_project_id.as_str(), stat_agent_cat, stat_work_role, call_latency_ms, sent_sticky_turn_state, cached_tool_tokens),
                                                            ok_out,
                                                        ).await?;
                                                        if resolved_provider_id != prev_provider {
                                                            compaction_pressure_state = ha_operators::fsm::update_compaction_pressure_state(
                                                                compaction_pressure_state,
                                                                ha_operators::fsm::CompactionPressureEvent::ModelChanged,
                                                            );
                                                        }
                                                        if !messages
                                                            .get(layout.frozen_len..)
                                                            .is_some_and(|live| {
                                                                live.iter().any(|m| {
                                                                    m.role == MessageRole::Assistant
                                                                })
                                                            })
                                                        {
                                                            allow_fallback_usage_calibration = false;
                                                        }
                                                        if rotated_this_step && pending_rotation.is_none() {
                                                            repeat_tool_chain.clear();
                                                            readonly_exploration_state.clear();
                                                            unsaved_progress_state.clear();
                                                            resource_ledger = Default::default();
                                                            tool_fold_cache_state.reset();
                                                            allow_fallback_usage_calibration = false;
                                                            truncation_retries_used = 0;
                                                        }
                                                        flow
                                                    }
                                                }
                                                Some(Err(err)) => {
                                                    let has_compactable = messages.len() > layout.frozen_len;
                                                    if ha_operators::fsm::evaluate_truncation_recovery(
                                                        ha_operators::fsm::TruncationRecoveryFacts {
                                                            was_cap_reduced: last_output_cap_fit.was_reduced,
                                                            is_max_tokens_finish: ha_operators::fsm::is_truncation_codec_error(
                                                                &err.code,
                                                                &err.message,
                                                            ),
                                                            is_pending_rotation: pending_rotation.is_some(),
                                                            retries_used: truncation_retries_used,
                                                            has_compactable_history: has_compactable,
                                                        },
                                                    ) == ha_operators::fsm::TruncationRecoveryAction::DiscardCompactAndRetry
                                                    {
                                                        truncation_retries_used = truncation_retries_used.saturating_add(1);
                                                        let rec = BTreeMap::from([
                                                            ("configuredMaxTokens".into(), json!(endpoint.max_tokens)),
                                                            ("effectiveMaxTokens".into(), json!(last_output_cap_fit.effective_max_tokens)),
                                                            ("finishReason".into(), json!(err.code)),
                                                            ("retryAttempt".into(), json!(truncation_retries_used)),
                                                        ]);
                                                        if let Err(append_err) = self.store.append(
                                                            &self.store.journal_path(task_id),
                                                            "model.output_truncated_retry",
                                                            rec,
                                                        ) {
                                                            return Err(format!("append model.output_truncated_retry failed: {append_err}"));
                                                        }
                                                        force_rotate_next_step = true;
                                                        turn.transition(TurnOp::CompactContext)?;
                                                        ControlFlow::Continue(())
                                                    } else {
                                                        let prev_provider = resolved_provider_id.clone();
                                                        let flow = self.handle_stream_step_model_error(
                                                            (task_id, snap, holder),
                                                            (abort_rx, tools, &messages, &turn_file_changes),
                                                            (&mut endpoint, &mut resolved_provider_id, &mut resolved_key_id, turn, &mut tried_providers, cache_key.as_deref(), session_id.as_deref()),
                                                            (stat_project_id.as_str(), stat_agent_cat, stat_work_role, call_latency_ms, sent_sticky_turn_state),
                                                            err,
                                                        ).await?;
                                                        if resolved_provider_id != prev_provider {
                                                            compaction_pressure_state = ha_operators::fsm::update_compaction_pressure_state(
                                                                compaction_pressure_state,
                                                                ha_operators::fsm::CompactionPressureEvent::ModelChanged,
                                                            );
                                                        }
                                                        flow
                                                    }
                                                }
                                            }
                                        } else {
                                            turn.transition(TurnOp::Abort)?;
                                            ControlFlow::Break(())
                                        }
                                        } else {
                                            turn.transition(TurnOp::Abort)?;
                                            ControlFlow::Break(())
                                        }
                                    }
                                    other => return Err(format!("unexpected prepared stream route: {other:?}")),
                                }
                            }
                        }
                    }
                    other => return Err(format!("unexpected entry stream route: {other:?}")),
                };

                let post_route = route_stream_step(
                    task_id,
                    turn,
                    StreamStepStage::PostStep { step_ended: step_flow.is_break(), has_tool_calls: saw_tool_calls, rotated_checkpoint: rotated_this_step, },
                    *abort_rx.borrow(),
                )?;
                if !post_route.continue_loop() {
                    if *abort_rx.borrow() && step_flow.is_continue() {
                        turn.transition(TurnOp::Abort)?;
                    }
                    if turn.phase != ha_operators::fsm::TurnLoopState::Aborted {
                        turn.transition(TurnOp::Finalize)?;
                    }
                    return Ok(());
                }
                if let StreamStepRoute::RetryBackoffOrRotate {
                    reset_codec_session,
                    reset_backend_request,
                } = post_route.route()
                {
                    if reset_codec_session {
                        codec = self.seed_codec_session_for_endpoint(
                            &endpoint,
                            cache_key.as_deref(),
                            session_id.as_deref(),
                        );
                    }
                    if reset_backend_request {
                        backend_request = None;
                    }
                }
                if resolved_provider_id != step_start_provider_id {
                    has_active_transient_retry = false;
                } else if next.step_retries > committed.step_retries
                    || next.empty_nudge_count > committed.empty_nudge_count
                {
                    has_active_transient_retry = true;
                }
                committed = next;
            }
        }
        .await;
        if let Err(reason) = result {
            self.escalate_terminal_task_failure(
                (task_id, &active_snap, holder),
                (&resolved_provider_id, &resolved_key_id, &endpoint.model),
                ("turn.step_failed", &reason),
                (&turn_file_changes, &tried_providers),
                None,
            );
        }
        messages
    }

    async fn invoke_stream_attempt(
        &self,
        task_id: &str,
        codec: &mut ha_operators::ModelCodecSession,
        r: ModelRequest,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Option<Result<ModelAttemptSuccess, RetryError>> {
        let attempt = async {
            let started = std::time::Instant::now();
            let mut fold = StreamAttemptEventFold::default();
            let mut pending_reasoning_delta = String::new();
            let mut last_reasoning_flush = std::time::Instant::now();
            let reasoning_flush_interval = std::time::Duration::from_millis(
                self.bedrock_tunables().turn_loop.sse_reasoning_flush_ms,
            );
            let mut saw_first_token = false;
            let mut last_activity_heartbeat = std::time::Instant::now();
            let activity_heartbeat_interval = std::time::Duration::from_secs(30);
            codec
                .invoke(&self.client, &r, |evt| {
                    let stream_activity_kind = match &evt {
                        ha_types::ModelEvent::ReasoningDelta { delta } if !delta.is_empty() => {
                            Some("model.reasoning")
                        }
                        ha_types::ModelEvent::TextDelta { delta } if !delta.is_empty() => {
                            Some("model.text")
                        }
                        _ => None,
                    };
                    if let Some(evt_kind) = stream_activity_kind {
                        if !saw_first_token
                            || last_activity_heartbeat.elapsed() >= activity_heartbeat_interval
                        {
                            saw_first_token = true;
                            last_activity_heartbeat = std::time::Instant::now();
                            let hb_ts = chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                            self.record_task_execution_activity(task_id, evt_kind, &hb_ts, None);
                        }
                    }
                    if let ha_types::ModelEvent::ReasoningDelta { delta } = &evt {
                        pending_reasoning_delta.push_str(delta);
                        if last_reasoning_flush.elapsed() >= reasoning_flush_interval {
                            let chunk = std::mem::take(&mut pending_reasoning_delta);
                            let mut payload = json!({ "taskId": task_id, "reasoningDelta": chunk });
                            self.attach_live_activity_fields(task_id, &mut payload);
                            self.broadcast_update("model.text", payload);
                            last_reasoning_flush = std::time::Instant::now();
                        }
                    }
                    fold.observe(evt, started.elapsed().as_millis() as u64);
                })
                .await;
            if !pending_reasoning_delta.is_empty() {
                let chunk = std::mem::take(&mut pending_reasoning_delta);
                let mut payload = json!({ "taskId": task_id, "reasoningDelta": chunk });
                self.attach_live_activity_fields(task_id, &mut payload);
                self.broadcast_update("model.text", payload);
            }
            let duration_ms = started.elapsed().as_millis() as u64;
            let settled = s5_stream_attempt_adjudicator().run(
                &StreamAttemptSettlementContext { fold: &fold },
                StreamAttemptSettlementRequest { duration_ms },
            );
            match settled {
                Ok(StreamAttemptSettlementOutcome::Settled {
                    text,
                    reasoning,
                    calls,
                    usage,
                    duration_ms,
                    first_token_ms,
                    finish_reason,
                }) => Ok((text, reasoning, calls, usage, duration_ms, first_token_ms, finish_reason)),
                Ok(StreamAttemptSettlementOutcome::Failed {
                    code,
                    message,
                    retryable,
                }) => Err(RetryError { code, message, retryable }),
                Err(chip_err) => Err(RetryError {
                    code: "stream.adjudicator".into(),
                    message: chip_err,
                    retryable: false,
                }),
            }
        };
        tokio::select! {
            biased;
            _ = abort_rx.wait_for(|aborted| *aborted) => None,
            r = attempt => Some(r),
        }
    }

    async fn handle_stream_step_model_output(
        self: &Arc<Self>,
        (task_id, snap, holder, ws_root, debug_path, role): (&str, &TaskSnapshot, &String, &PathBuf, &std::path::Path, ConsoleAgentRole),
        (abort_rx, tool_policy, messages, prompt, layout): (
            &mut watch::Receiver<bool>,
            &ha_operators::fsm::TurnToolPolicy,
            &mut Vec<ModelMessage>,
            &mut Option<TransientPrompt>,
            &mut super::super::context::TurnLayout,
        ),
        (endpoint, resolved_provider_id, resolved_key_id, turn, tried_providers, is_ceo_emergency_pool, cache_key, session_id): (
            &mut ha_types::ModelEndpointConfig,
            &mut String,
            &mut String,
            &mut TurnStepCounters,
            &mut std::collections::HashSet<String>,
            bool,
            Option<&str>,
            Option<&str>,
        ),
        (turn_file_changes, turn_tool_calls_used, turn_tool_trace, last_failed_tool, consecutive_tool_failures, repeat_tool_chain, readonly_exploration_state, unsaved_progress_state, resource_ledger, compaction_pressure_state, tool_fold_cache_state, pending_rotation, rotated_this_step): (
            &mut Vec<FileChangeRecord>,
            &mut usize,
            &mut Vec<String>,
            &mut Option<String>,
            &mut u8,
            &mut ha_operators::fsm::RepeatToolChain,
            &mut ha_operators::fsm::ReadonlyExplorationState,
            &mut ha_operators::fsm::UnsavedProgressPacingState,
            &mut super::super::tool_exec::IncrementalResourceLedger,
            &mut ha_operators::fsm::CompactionPressureState,
            &mut super::super::tool_fold::ToolFoldCacheAnchorState,
            &mut Option<super::super::context::PendingCheckpointRotation>,
            &mut bool,
        ),
        (active_atomic_save, force_rotate_next_step, unanswered_human_steps): (
            &mut Option<Arc<crate::PendingAtomicCheckpointSave>>,
            &mut bool,
            &mut Option<u8>,
        ),
        (stat_project_id, stat_agent_cat, stat_work_role, call_latency_ms, sent_sticky_turn_state, cached_tool_tokens): (
            &str,
            &str,
            &str,
            u64,
            bool,
            usize,
        ),
        ok_out: ModelAttemptSuccess,
    ) -> Result<ControlFlow<()>, String> {
        let (text, reasoning, tool_calls, usage, model_duration_ms, first_token_ms, _finish_reason) = ok_out;
        let now_epoch_ms = chrono::Utc::now().timestamp_millis();
        let round_model_timing = ha_operators::stats_op::compute_round_model_timing(
            &endpoint.model, &text, &tool_calls, usage.as_ref(), model_duration_ms, first_token_ms,
        );
        let save_logs = self.save_success_logs_enabled();
        let debug_req_id = save_logs.then(|| {
            self.next_hierarchical_request_id(holder, snap.ticket_id.as_deref().or(Some(task_id)))
        });
        let cleaned_text = Self::strip_zero_width_and_trim(&text);
        let pending_rotation_active = pending_rotation.is_some();

        let (output_snap_opt, resolved_decision, candidate) = if pending_rotation_active {
            (None, None, None)
        } else {
            match self.store.rebuild_task_snapshot(task_id) {
                None => (None, None, None),
                Some(output_snap) => {
                    let check_delegations = tool_calls.is_empty() && !text.trim().is_empty();
                    let output_facts = ha_operators::fsm::object_coupling_table::OutputFacts::from_task(
                        &output_snap,
                        holder,
                        Self::is_shared_main_session_task(&output_snap),
                        check_delegations && self.has_inflight_delegations(task_id),
                        check_delegations && self.has_pending_timer(task_id),
                    );
                    turn.tried_provider_count = tried_providers.len();
                    let max_empty_response_retries = self
                        .bedrock_tunables()
                        .turn_loop
                        .max_empty_response_retries
                        .min(u8::MAX as usize) as u8;
                    let initial_plan = ha_operators::fsm::turn_fsm_op::evaluate_turn_model_output_with_tunables(
                        turn,
                        &ha_operators::fsm::TurnModelOutputContext {
                            output_facts,
                            has_tool_calls: !tool_calls.is_empty(),
                            has_text: !text.trim().is_empty(),
                            is_ceo_emergency_pool,
                        },
                        max_empty_response_retries,
                    );
                    let (dec, cand) = match initial_plan {
                        TurnStepDecision::TryFailoverOnEmptyResponse => {
                            let cand = crate::provider_router::resolve_next_fallback_via_chip(self, snap, tried_providers)
                                .await?;
                            let tried = cand.as_ref().map(|(_, pid, _)| tried_providers.contains(pid));
                            (
                                TurnStepDecision::empty_lookup_result_with_max(
                                    turn,
                                    tried,
                                    max_empty_response_retries,
                                ),
                                cand,
                            )
                        }
                        d => (d, None),
                    };
                    (Some(output_snap), Some(dec), cand)
                }
            }
        };

        let out_plan = {
            let failover_target = candidate.as_ref().map(|(ep, pid, _)| (pid.as_str(), ep.model.as_str()));
            let out_ctx = StreamStepOutputContext {
                policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
                task_id,
                holder,
                stat_project_id,
                stat_agent_cat,
                stat_work_role,
                resolved_provider_id,
                resolved_key_id,
                model_name: &endpoint.model,
                text: &text,
                cleaned_text: &cleaned_text,
                reasoning: &reasoning,
                tool_calls: &tool_calls,
                pending_rotation_active,
                usage: usage.as_ref(),
                round_model_timing: &round_model_timing,
                save_success_logs_enabled: save_logs,
                debug_request_id: debug_req_id.as_deref(),
                messages,
                tools: &tool_policy.tools,
                turn_tool_trace,
                resolved_decision: resolved_decision.as_ref(),
                failover_target,
            };
            let res = s5_stream_step_output_adjudicator().run(
                &out_ctx,
                StreamStepOutputRequest {
                    step_index: turn.step_index,
                    call_latency_ms,
                    now_epoch_ms,
                    pending_rotation_active,
                    is_user_facing_holder: is_user_facing_holder_key_pure(holder),
                },
            )?;
            res
        };

        if out_plan.has_valid_response {
            if out_plan.confirm_resume_and_inbox {
                self.confirm_turn_resume(task_id, layout)?;
                self.confirm_inbox_notices(task_id, holder, &mut layout.inbox)
                    .map_err(|err| err.to_string())?;
            }
            self.clear_task_error_backoff(task_id);
            self.record_provider_congestion_success(resolved_provider_id);
            self.record_provider_outcome(resolved_provider_id, true, call_latency_ms, Some(&endpoint.model), None);
            drop(self.cascade_auto_retry_on_healthy_inference(task_id));
        }
        let mut usage_record = out_plan.usage_record;
        usage_record.cache_slot = cache_key.map(ToString::to_string);
        usage_record.sticky_turn_state_hit = Some(sent_sticky_turn_state);
        self.record_model_usage_for_context(&usage_record, !pending_rotation_active);

        if let Some(dbg_data) = out_plan.debug_exchange_data {
            if let Err(err) = self.store.append(debug_path, "debug.exchange", dbg_data) {
                eprintln!("[ha-runtime][turn_loop] append debug.exchange failed: {err}");
            }
        }

        let mut wrote_live_output = false;
        for (kind, label, opt_map) in [
            ("model.reasoning", "模型思考中", out_plan.reasoning_journal_data),
            ("model.text", "输出响应中", out_plan.text_journal_data),
        ] {
            if let Some(map) = opt_map {
                let entry = self
                    .store
                    .append(&self.store.journal_path(task_id), kind, map)
                    .map_err(|err| format!("append {kind} failed: {err}"))?;
                wrote_live_output = true;
                self.record_task_real_progress(task_id, kind, None, &entry.ts, Some(label));
            }
        }
        if wrote_live_output {
            let mut payload = json!({ "taskId": task_id });
            self.attach_live_activity_fields(task_id, &mut payload);
            self.broadcast_update("model.text", payload);
        }

        if pending_rotation_active {
            return self
                .settle_pending_checkpoint_rotation_response(
                    (task_id, snap, holder, role),
                    (abort_rx, tool_policy, messages, prompt, layout),
                    (endpoint, resolved_provider_id, resolved_key_id, turn, tried_providers, is_ceo_emergency_pool, cache_key, session_id),
                    (turn_file_changes, compaction_pressure_state, pending_rotation, rotated_this_step),
                    active_atomic_save,
                    &text,
                )
                .await;
        }

        *prompt = None;
        if output_snap_opt.is_none() {
            self.report_turn_failure(task_id, "turn.snapshot_missing", "无法读取本轮任务快照，拒绝猜测输出出口。");
            return Ok(ControlFlow::Break(()));
        }

        turn.transition(resolved_decision.expect("resolved when output_snap_opt is Some").operation())?;

        if let PostDecisionOutputActionPlan::FailoverEmptyResponse { failover_journal_data } = out_plan.action {
            let (fb_ep, fb_pid, fb_key) = candidate.ok_or("missing admitted backup endpoint")?;
            let fo_entry = self.store
                .append(&self.store.journal_path(task_id), "provider.failover", failover_journal_data)
                .map_err(|e| e.to_string())?;
            self.record_task_execution_activity(
                task_id,
                "provider.failover",
                &fo_entry.ts,
                Some(&format!("切换备用模型（{}）", fb_ep.model)),
            );
            tried_providers.insert(fb_pid.clone());
            self.invalidate_sticky_turn_state(endpoint, cache_key, session_id);
            *endpoint = fb_ep;
            *resolved_provider_id = fb_pid;
            *resolved_key_id = fb_key;
            self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
            return Ok(ControlFlow::Continue(()));
        }

        let flow = match out_plan.action {
            PostDecisionOutputActionPlan::PendingRotationHandledSeparately
            | PostDecisionOutputActionPlan::FailoverEmptyResponse { .. } => {
                return Ok(ControlFlow::Continue(()));
            }
            PostDecisionOutputActionPlan::RetryEmptyResponse {
                retry_receipt_data,
                delay_secs,
                next_prompt,
            } => {
                self.store
                    .append(&self.store.journal_path(task_id), "task.empty_response_retry", retry_receipt_data)
                    .map_err(|err| err.to_string())?;
                tokio::select! {
                    biased;
                    _ = abort_rx.wait_for(|v| *v) => ControlFlow::Break(()),
                    _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {
                        if let Some(p) = next_prompt {
                            *prompt = Some(p);
                        }
                        ControlFlow::Continue(())
                    }
                }
            }
            PostDecisionOutputActionPlan::FailTerminalEmptyResponse {
                error_code,
                error_summary,
                request_context,
            } => {
                self.escalate_terminal_task_failure(
                    (task_id, snap, holder),
                    (resolved_provider_id, resolved_key_id, &endpoint.model),
                    (error_code, &error_summary),
                    (turn_file_changes, tried_providers),
                    Some(request_context),
                );
                ControlFlow::Break(())
            }
            PostDecisionOutputActionPlan::NudgeExitContract { assistant_msg, next_prompt } => {
                messages.push(assistant_msg);
                *prompt = Some(next_prompt);
                ControlFlow::Continue(())
            }
            PostDecisionOutputActionPlan::FailMissingExitContract {
                assistant_msg,
                append_explicit_chat_text,
                checkpoint_summary,
                checkpoint_process,
                return_failed_turn_to_creator,
            } => {
                messages.push(assistant_msg);
                if let Some(ref chat_txt) = append_explicit_chat_text {
                    self.append_chat("assistant", chat_txt, Some(holder), Some(task_id), &[]);
                }
                if let Err(err) = Self::commit_terminal_summary(
                    &self.store,
                    snap,
                    "failed",
                    &checkpoint_summary,
                    checkpoint_process,
                    turn_file_changes,
                ) {
                    self.report_checkpoint_failure(task_id, &err);
                } else {
                    self.report_turn_failure(task_id, "missing_exit_contract", &checkpoint_summary);
                    if return_failed_turn_to_creator {
                        self.return_failed_turn(task_id, holder, &checkpoint_summary);
                    }
                }
                ControlFlow::Break(())
            }
            PostDecisionOutputActionPlan::CompletePlainText {
                assistant_msg,
                effect,
                process_text,
            } => {
                messages.push(assistant_msg);
                self.execute_turn_output(snap, holder, effect, &text, &process_text, turn_file_changes);
                ControlFlow::Break(())
            }
            PostDecisionOutputActionPlan::ExecuteToolCalls {
                append_explicit_chat_text,
                assistant_msg,
            } => {
                if let Some(ref chat_txt) = append_explicit_chat_text {
                    self.append_chat("assistant", chat_txt, Some(holder), Some(task_id), &[]);
                }
                messages.push(assistant_msg);
                let batch_outcome = self
                    .execute_turn_tools(
                        (task_id, snap, holder, role),
                        (ws_root, tool_policy),
                        (tool_calls, &round_model_timing),
                        abort_rx,
                        super::super::tool_exec::TurnToolState {
                            messages: std::mem::take(messages),
                            turn_file_changes: std::mem::take(turn_file_changes),
                            turn_tool_calls_used: *turn_tool_calls_used,
                            turn_tool_trace: std::mem::take(turn_tool_trace),
                            last_failed_tool: last_failed_tool.take(),
                            consecutive_tool_failures: *consecutive_tool_failures,
                            repeat_tool_chain: std::mem::take(repeat_tool_chain),
                            readonly_exploration_state: std::mem::take(readonly_exploration_state),
                            unsaved_progress_state: std::mem::take(unsaved_progress_state),
                            resource_ledger: std::mem::take(resource_ledger),
                            consumed_journal_len: layout.journal_len,
                            checkpoint_count: layout.checkpoint_count,
                            seen_goal_patch_seq: layout.seen_goal_patch_seq,
                            folded_goal_patch_seq: layout.folded_goal_patch_seq,
                            frozen_len: layout.frozen_len,
                            cached_tool_tokens,
                            unanswered_human_steps: *unanswered_human_steps,
                            inbox: std::mem::take(&mut layout.inbox),
                        },
                    )
                    .await;
                layout.inbox = batch_outcome.state.inbox;
                *unanswered_human_steps = batch_outcome.state.unanswered_human_steps;
                *prompt = batch_outcome.prompt;
                *messages = batch_outcome.state.messages;
                *turn_file_changes = batch_outcome.state.turn_file_changes;
                *turn_tool_calls_used = batch_outcome.state.turn_tool_calls_used;
                *turn_tool_trace = batch_outcome.state.turn_tool_trace;
                *last_failed_tool = batch_outcome.state.last_failed_tool;
                *consecutive_tool_failures = batch_outcome.state.consecutive_tool_failures;
                *repeat_tool_chain = batch_outcome.state.repeat_tool_chain;
                *readonly_exploration_state = batch_outcome.state.readonly_exploration_state;
                *unsaved_progress_state = batch_outcome.state.unsaved_progress_state;
                *resource_ledger = batch_outcome.state.resource_ledger;
                layout.seen_goal_patch_seq = batch_outcome.state.seen_goal_patch_seq;
                if batch_outcome.turn_ended {
                    if self.take_pending_context_reset(task_id).is_some() {
                        self.clear_live_turn_context(task_id);
                    }
                    use ha_operators::checkpoint_op::{
                        evaluate_turn_stop_compaction_policy, TurnStopCompactionExecution,
                        TurnStopTrigger,
                    };
                    let policy = evaluate_turn_stop_compaction_policy(
                        TurnStopTrigger::PendingAtomicSave,
                        true,
                        true,
                    );
                    let pending_candidate = self
                        .peek_pending_atomic_checkpoint_save(task_id)
                        .or_else(|| active_atomic_save.take());
                    if let Some(atomic_save) = pending_candidate.filter(|_| {
                        policy.execution_for_owner(true)
                            == TurnStopCompactionExecution::SyncBeforeFinalize
                    }) {
                        match self
                            .run_semantic_compaction_for_task(
                                task_id,
                                policy.lifecycle_trigger(),
                                Some(&atomic_save),
                                Some(messages),
                                Some(layout.frozen_len),
                                turn_file_changes,
                                Some(abort_rx),
                            )
                            .await
                        {
                            Ok(_) => {
                                self.ack_pending_atomic_checkpoint_save(task_id, &atomic_save);
                            }
                            Err(err) => {
                                eprintln!(
                                    "[turn_stop_compaction] same-turn flush failed for {task_id}: {} — active checkpoint remains Pending for pre-reopen barrier",
                                    err.message
                                );
                            }
                        }
                    }
                    ControlFlow::Break(())
                } else {
                    if let Some(atomic_save) = self.peek_pending_atomic_checkpoint_save(task_id) {
                        let keep_existing_explicit = active_atomic_save
                            .as_ref()
                            .is_some_and(|existing| {
                                atomic_save.from_goal_update && !existing.from_goal_update
                            });
                        if keep_existing_explicit {
                            if let Some(existing) = active_atomic_save.as_mut() {
                                Arc::make_mut(existing).defer_on_steering = true;
                            }
                        } else {
                            *active_atomic_save = Some(atomic_save);
                        }
                        *force_rotate_next_step = true;
                    } else if let Some(reset) = self.take_pending_context_reset(task_id) {
                        match self.rebuild_context_after_checkpoint_branch(
                            task_id,
                            holder,
                            role,
                            &tool_policy.tools,
                            &reset,
                        ) {
                            Ok((new_messages, new_layout)) => {
                                *messages = new_messages;
                                *layout = new_layout;
                                repeat_tool_chain.clear();
                                readonly_exploration_state.clear();
                                unsaved_progress_state.clear();
                                *resource_ledger = Default::default();
                                tool_fold_cache_state.reset();
                                *prompt = None;
                            }
                            Err(reason) => {
                                turn.transition(TurnOp::Fail)?;
                                self.fail_context_preparation(task_id, &reason, turn_file_changes);
                                return Ok(ControlFlow::Break(()));
                            }
                        }
                    } else {
                        let spill_dir = self.playground_dir().join(".ha-tmp").join("spills");
                        let fold_report = super::super::tool_fold::fold_old_tool_outputs_aligned_with_tunables(
                            task_id,
                            &spill_dir,
                            layout.frozen_len,
                            messages,
                            &self.bedrock_tunables().context,
                            tool_fold_cache_state,
                        );
                        if fold_report.folded_count > 0 {
                            layout.token_cursor =
                                ha_operators::context_op::budget::TokenCursor::default();
                        }
                    }
                    ControlFlow::Continue(())
                }
            }
        };

        let aborted = *abort_rx.borrow();
        turn.after_output(flow.is_break(), aborted)?;
        Ok(if aborted { ControlFlow::Break(()) } else { flow })
    }

    async fn settle_pending_checkpoint_rotation_response(
        self: &Arc<Self>,
        (task_id, snap, holder, role): (&str, &TaskSnapshot, &String, ConsoleAgentRole),
        (abort_rx, tool_policy, messages, prompt, layout): (
            &mut watch::Receiver<bool>,
            &ha_operators::fsm::TurnToolPolicy,
            &mut Vec<ModelMessage>,
            &Option<TransientPrompt>,
            &mut super::super::context::TurnLayout,
        ),
        (endpoint, resolved_provider_id, resolved_key_id, turn, tried_providers, is_ceo_emergency_pool, cache_key, session_id): (
            &mut ha_types::ModelEndpointConfig,
            &mut String,
            &mut String,
            &mut TurnStepCounters,
            &mut std::collections::HashSet<String>,
            bool,
            Option<&str>,
            Option<&str>,
        ),
        (turn_file_changes, compaction_pressure_state, pending_rotation, rotated_this_step): (
            &mut [FileChangeRecord],
            &mut ha_operators::fsm::CompactionPressureState,
            &mut Option<super::super::context::PendingCheckpointRotation>,
            &mut bool,
        ),
        active_atomic_save: &mut Option<Arc<crate::PendingAtomicCheckpointSave>>,
        text: &str,
    ) -> Result<ControlFlow<()>, String> {
        turn.tried_provider_count = tried_providers.len();
        let turn_step = TurnStepRef::new(task_id, turn.step_index)?;
        let mut action = s5_checkpoint_rotation_response().run(
            &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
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
            let candidate = crate::provider_router::resolve_next_fallback_via_chip(self, snap, tried_providers)
                .await?;
            let already_tried = candidate.as_ref().map(|(_, pid, _)| tried_providers.contains(pid));
            action = resolve_checkpoint_rotation_empty_lookup(turn, already_tried);
            if action == CheckpointRotationAction::TryFailoverEmptySummary {
                failover_candidate = candidate;
            }
        }
        match action {
            CheckpointRotationAction::Abort => {
                pending_rotation.take();
                turn.transition(TurnOp::Abort)?;
                Ok(ControlFlow::Break(()))
            }
            CheckpointRotationAction::TryFailoverEmptySummary => {
                let (fb_ep, fb_pid, fb_key) = failover_candidate.ok_or("missing admitted backup endpoint")?;
                turn.transition(TurnOp::SwitchEmpty)?;
                let fm = build_empty_response_failover_journal_pure(
                    resolved_provider_id, &endpoint.model, &fb_pid, &fb_ep.model,
                    "checkpoint_rotation_empty_summary",
                );
                let fo_entry = self.store
                    .append(&self.store.journal_path(task_id), "provider.failover", fm)
                    .map_err(|e| e.to_string())?;
                self.record_task_execution_activity(
                    task_id,
                    "provider.failover",
                    &fo_entry.ts,
                    Some(&format!("切换备用模型（{}）", fb_ep.model)),
                );
                tried_providers.insert(fb_pid.clone());
                self.invalidate_sticky_turn_state(endpoint, cache_key, session_id);
                *endpoint = fb_ep;
                *resolved_provider_id = fb_pid;
                *resolved_key_id = fb_key;
                self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
                Ok(ControlFlow::Continue(()))
            }
            CheckpointRotationAction::RetryEmptySummary { next_empty_count, delay_secs } => {
                turn.transition(TurnOp::Empty)?;
                let receipt = build_empty_response_retry_journal_pure(
                    next_empty_count, delay_secs, "checkpoint_rotation_empty_summary",
                );
                self.store
                    .append(&self.store.journal_path(task_id), "task.empty_response_retry", receipt)
                    .map_err(|err| err.to_string())?;
                tokio::select! {
                    biased;
                    _ = abort_rx.wait_for(|v| *v) => {
                        turn.transition(TurnOp::Abort)?;
                        return Ok(ControlFlow::Break(()));
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                }
                Ok(ControlFlow::Continue(()))
            }
            CheckpointRotationAction::FailTerminalEmptySummary { max_retries } => {
                pending_rotation.take();
                turn.transition(TurnOp::Fail)?;
                let reason = super::super::context::context_error(
                    "context.budget.empty_handoff",
                    format!("轮内阶段总结连续 {max_retries} 次为空"),
                );
                self.fail_context_preparation(task_id, &reason, turn_file_changes);
                Ok(ControlFlow::Break(()))
            }
            CheckpointRotationAction::CommitSummary => {
                let mut rot = pending_rotation.take().expect("pending_rotation verified Some");
                let ctx_tunables = self.bedrock_tunables().context;
                let summary_limits = ha_operators::fsm::compaction_hygiene_op::SummaryCompactionLimits {
                    tool_result_threshold_chars: ctx_tunables.summary_tool_result_threshold_chars,
                    tool_result_head_chars: ctx_tunables.summary_tool_result_head_chars,
                    tool_result_tail_chars: ctx_tunables.summary_tool_result_tail_chars,
                    max_summary_omissions: ctx_tunables.max_summary_omissions,
                };
                ha_operators::fsm::compaction_hygiene_op::apply_summary_compaction_limits_to_span(
                    &mut rot.compacted_span,
                    ctx_tunables.recent_quote_max_chars,
                    summary_limits,
                );
                match self.commit_rotated_checkpoint_and_rebuild_context(
                    super::super::context::RotatedCheckpointCommitParams {
                        task_id,
                        snap,
                        holder,
                        role,
                        endpoint,
                        tools: &tool_policy.tools,
                        turn_file_changes,
                        rot,
                        summary_text: text,
                        prompt: prompt.as_ref(),
                        atomic_save: active_atomic_save.as_deref(),
                    },
                ) {
                    Ok(outcome) => {
                        use super::super::context::RotationResult;
                        match outcome {
                            RotationResult::ExpandSummary(next) => *pending_rotation = Some(next),
                            RotationResult::Published(new_messages, new_layout) => {
                                *messages = new_messages;
                                *layout = new_layout;
                                if let Some(saved) = active_atomic_save.take() {
                                    self.ack_pending_atomic_checkpoint_save(task_id, &saved);
                                }
                                *compaction_pressure_state = ha_operators::fsm::update_compaction_pressure_state(
                                    *compaction_pressure_state,
                                    ha_operators::fsm::CompactionPressureEvent::Succeeded,
                                );
                            }
                        }
                        *rotated_this_step = true;
                        turn.transition(TurnOp::RotateCheckpoint)?;
                        Ok(ControlFlow::Continue(()))
                    }
                    Err(reason) => {
                        let ev = if reason.code == "context.budget.summary_too_large" {
                            ha_operators::fsm::CompactionPressureEvent::FailedTooLarge
                        } else {
                            ha_operators::fsm::CompactionPressureEvent::FailedOther
                        };
                        *compaction_pressure_state = ha_operators::fsm::update_compaction_pressure_state(
                            *compaction_pressure_state,
                            ev,
                        );
                        turn.transition(TurnOp::Fail)?;
                        self.fail_context_preparation(task_id, &reason, turn_file_changes);
                        Ok(ControlFlow::Break(()))
                    }
                }
            }
        }
    }

    fn emit_task_retry_resumed_if_needed(
        &self,
        task_id: &str,
        has_active_transient_retry: &mut bool,
        provider_id: &str,
        model: &str,
    ) {
        if !std::mem::take(has_active_transient_retry) {
            return;
        }
        let resumed_data = BTreeMap::from([
            ("providerId".into(), json!(provider_id)),
            ("model".into(), json!(model)),
            ("reason".into(), json!("重试退避结束，继续模型推理")),
        ]);
        if let Ok(resumed_entry) = self.store.append(
            &self.store.journal_path(task_id),
            "task.retry_resumed",
            resumed_data,
        ) {
            self.record_task_execution_activity(
                task_id,
                "task.retry_resumed",
                &resumed_entry.ts,
                Some(&format!("重试已恢复（{model}）")),
            );
            let mut payload = json!({
                "taskId": task_id,
                "providerId": provider_id,
                "model": model,
                "reason": "重试退避结束，继续模型推理",
            });
            self.attach_live_activity_fields(task_id, &mut payload);
            self.broadcast_update("task.retry_resumed", payload);
        }
    }

    async fn handle_stream_step_model_error(
        self: &Arc<Self>,
        (task_id, snap, holder): (&str, &TaskSnapshot, &String),
        (abort_rx, tools, messages, turn_file_changes): (
            &mut watch::Receiver<bool>,
            &[ha_types::ToolDefinition],
            &[ModelMessage],
            &[FileChangeRecord],
        ),
        (endpoint, resolved_provider_id, resolved_key_id, turn, tried_providers, cache_key, session_id): (
            &mut ha_types::ModelEndpointConfig,
            &mut String,
            &mut String,
            &mut TurnStepCounters,
            &mut std::collections::HashSet<String>,
            Option<&str>,
            Option<&str>,
        ),
        (stat_project_id, stat_agent_cat, stat_work_role, call_latency_ms, sent_sticky_turn_state): (
            &str,
            &str,
            &str,
            u64,
            bool,
        ),
        err: RetryError,
    ) -> Result<ControlFlow<()>, String> {
        let pre_error_kind = ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message);
        let turn_loop_tunables = self.bedrock_tunables().turn_loop;
        let needs_backup = turn
            .error_plan_with_tunables(
                pre_error_kind,
                err.retryable,
                snap.is_design_member(),
                *abort_rx.borrow(),
                turn_loop_tunables.max_transient_retries,
                turn_loop_tunables.transient_retries_before_failover,
            )
            .needs_backup();
        let fb_candidate = if needs_backup {
            let exclude: Vec<String> = tried_providers.iter().cloned().collect();
            self.resolve_next_healthy_fallback_endpoint(snap, &exclude).await?
        } else {
            None
        };

        let now_epoch_ms = chrono::Utc::now().timestamp_millis();
        let sample_suffix = uuid::Uuid::new_v4().simple().to_string()[..6].to_string();
        let mut tried_after_set = tried_providers.clone();
        if let Some((_, ref fb_pid, _)) = fb_candidate {
            tried_after_set.insert(fb_pid.clone());
        }
        let tried_after_vec: Vec<String> = tried_after_set.into_iter().collect();

        let err_plan = {
            let failover_target = fb_candidate.as_ref().map(|(ep, pid, _)| (pid.as_str(), ep.model.as_str()));
            let err_ctx = StreamStepErrorContext {
                policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
                counters_before: *turn,
                is_design_member: snap.is_design_member(),
                error_code: &err.code,
                error_message: &err.message,
                error_retryable: err.retryable,
                task_id,
                holder,
                stat_project_id,
                stat_agent_cat,
                stat_work_role,
                resolved_provider_id,
                resolved_key_id,
                model_name: &endpoint.model,
                base_url: &endpoint.base_url,
                message_count: messages.len(),
                tools,
                tried_providers_after_insert: &tried_after_vec,
                sample_id_suffix: &sample_suffix,
                failover_target,
                max_transient_retries: turn_loop_tunables.max_transient_retries,
                transient_retries_before_failover: turn_loop_tunables.transient_retries_before_failover,
            };
            let res = s5_stream_step_error_adjudicator().run(
                &err_ctx,
                StreamStepErrorRequest {
                    call_latency_ms,
                    now_epoch_ms,
                    has_backup_candidate: fb_candidate.is_some(),
                    aborted: *abort_rx.borrow(),
                },
            )?;
            res
        };

        *turn = err_plan.next_counters;

        if let Some((attempt, base_delay_ms)) = err_plan.retry_backoff_attempt_and_base_ms {
            let delay_ms = self.record_provider_congestion_retry_feedback(
                resolved_provider_id, err_plan.error_kind, attempt, base_delay_ms, task_id,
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
        if err_plan.record_provider_failure_outcome {
            self.record_provider_outcome(
                resolved_provider_id, false, call_latency_ms, Some(&endpoint.model), Some(&err.message),
            );
        }

        Ok(match err_plan.follow_up {
            StreamErrorFollowUpPlan::Abort => ControlFlow::Break(()),
            StreamErrorFollowUpPlan::RetryContinue => ControlFlow::Continue(()),
            StreamErrorFollowUpPlan::FailoverContinue { error_sample, mut failover_journal_base } => {
                let (fb_ep, fb_pid, fb_key) = fb_candidate.expect("checked Some");
                tried_providers.insert(fb_pid.clone());
                self.record_provider_failover_event(resolved_provider_id);
                if let Some(path) = ha_operators::error_sample_op::save_error_sample(&self.config.data_root, error_sample) {
                    failover_journal_base.insert("errorSamplePath".into(), json!(path));
                }
                if let Some(ref usage_rec) = err_plan.failed_usage_record {
                    let mut rec = usage_rec.clone();
                    rec.cache_slot = cache_key.map(ToString::to_string);
                    rec.sticky_turn_state_hit = Some(sent_sticky_turn_state);
                    self.record_model_usage(&rec);
                }
                let fo_entry = self.store
                    .append(&self.store.journal_path(task_id), "provider.failover", failover_journal_base)
                    .map_err(|e| e.to_string())?;
                self.record_task_execution_activity(
                    task_id,
                    "provider.failover",
                    &fo_entry.ts,
                    Some(&format!("切换备用模型（{}）", fb_ep.model)),
                );
                self.invalidate_sticky_turn_state(endpoint, cache_key, session_id);
                *endpoint = fb_ep;
                *resolved_provider_id = fb_pid;
                *resolved_key_id = fb_key;
                self.note_task_live_endpoint(task_id, resolved_provider_id, &endpoint.model);
                ControlFlow::Continue(())
            }
            StreamErrorFollowUpPlan::FailTerminalBreak { error_summary, request_context } => {
                if let Some(ref usage_rec) = err_plan.failed_usage_record {
                    let mut rec = usage_rec.clone();
                    rec.cache_slot = cache_key.map(ToString::to_string);
                    rec.sticky_turn_state_hit = Some(sent_sticky_turn_state);
                    self.record_model_usage(&rec);
                }
                self.escalate_terminal_task_failure(
                    (task_id, snap, holder),
                    (resolved_provider_id, resolved_key_id, &endpoint.model),
                    (&err.code, &error_summary),
                    (turn_file_changes, tried_providers),
                    Some(request_context),
                );
                ControlFlow::Break(())
            }
        })
    }
}

fn route_stream_step(
    task_id: &str,
    counters: &ha_operators::fsm::TurnStepCounters,
    stage: ha_operators::subjects::s5_turn_verification::StreamStepStage,
    aborted: bool,
) -> Result<ha_types::AdmittedStreamStepRoute, String> {
    use ha_operators::subjects::s5_turn_verification::{
        s5_stream_step_route, StreamStepRouteRequest, DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
    };
    use pipeline_runtime::ontology::CompositeChip;
    s5_stream_step_route().run(
        &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
        StreamStepRouteRequest {
            turn_step: ha_types::TurnStepRef::new(task_id, counters.step_index)?,
            counters: *counters,
            stage,
            aborted,
        },
    )
}

fn sticky_turn_key_for_attempt(
    endpoint: &ha_types::ModelEndpointConfig,
    cache_key: Option<&str>,
    session_id: Option<&str>,
) -> Option<ha_operators::cache_slot_op::StickyTurnKey> {
    let key_id = cache_key.or(session_id)?.trim();
    if key_id.is_empty() {
        return None;
    }
    Some(ha_operators::cache_slot_op::StickyTurnKey {
        endpoint_url: endpoint.base_url.clone(),
        protocol: endpoint.protocol,
        model: endpoint.model.clone(),
        prompt_cache_key: key_id.to_string(),
    })
}

impl KernelRuntime {
    fn seed_codec_session_for_endpoint(
        &self,
        endpoint: &ha_types::ModelEndpointConfig,
        cache_key: Option<&str>,
        session_id: Option<&str>,
    ) -> ha_operators::ModelCodecSession {
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let seeded = sticky_turn_key_for_attempt(endpoint, cache_key, session_id).and_then(|key| {
            self.sticky_turn_states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key, now_ms)
                .map(ToString::to_string)
        });
        ha_operators::ModelCodecSession::with_turn_state(seeded)
    }

    fn invalidate_sticky_turn_state(
        &self,
        endpoint: &ha_types::ModelEndpointConfig,
        cache_key: Option<&str>,
        session_id: Option<&str>,
    ) {
        if let Some(key) = sticky_turn_key_for_attempt(endpoint, cache_key, session_id) {
            let action = ha_operators::cache_slot_op::evaluate_sticky_turn_action(
                ha_operators::cache_slot_op::StickyTurnOutcomeInput {
                    is_2xx: false,
                    has_non_empty_header: false,
                    is_failover: true,
                    has_transport_or_sse_error: false,
                },
            );
            let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
            self.sticky_turn_states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply_action(key, action, None, 0, now_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovering_empty_response_abort_transitions_cleanly_to_aborted() {
        let mut turn = TurnStepCounters {
            phase: ha_operators::fsm::TurnLoopState::CallingModel,
            ..Default::default()
        };
        turn.transition(TurnOp::Empty).expect("enter RecoveringEmptyResponse");
        assert_eq!(turn.phase, ha_operators::fsm::TurnLoopState::RecoveringEmptyResponse);

        turn.transition(TurnOp::Abort).expect("abort from RecoveringEmptyResponse");
        assert_eq!(turn.phase, ha_operators::fsm::TurnLoopState::Aborted);

        let post = route_stream_step(
            "task-abort-test",
            &turn,
            StreamStepStage::PostStep {
                step_ended: true,
                has_tool_calls: false,
                rotated_checkpoint: false,
            },
            true,
        )
        .expect("PostStep route must accept Aborted phase");
        assert!(!post.continue_loop());
        assert_eq!(turn.phase, ha_operators::fsm::TurnLoopState::Aborted);
    }

    #[test]
    fn pause_auto_summary_restores_original_messages_instead_of_compaction_prompt() {
        let original = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "sys".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "real user task".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        ];
        let mut req_messages = vec![ModelMessage {
            role: MessageRole::User,
            content: "COMPACTION PROMPT MUST NOT BE SENT".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }];
        let resume = ModelMessage {
            role: MessageRole::User,
            content: "resume".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        let reminder = ModelMessage {
            role: MessageRole::User,
            content: "reminder".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        };

        restore_messages_for_paused_auto_summary(
            &mut req_messages,
            Some(original.clone()),
            &original,
            Some(&resume),
            None,
            Some(reminder.clone()),
        );

        assert!(!req_messages
            .iter()
            .any(|m| m.content.contains("COMPACTION PROMPT")));
        assert_eq!(req_messages.len(), 4);
        assert_eq!(req_messages[0].content, "sys");
        assert_eq!(req_messages[1].content, "real user task");
        assert_eq!(req_messages[2].content, "resume");
        assert_eq!(req_messages[3].content, "reminder");
    }
}
