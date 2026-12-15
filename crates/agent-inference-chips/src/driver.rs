//! Thin domain-agnostic async turn driver composing the compiled context, protocol, and inference chips.

use crate::context::{
    checkpoint_rotate_chip, context_assemble_chip, step_budget_gate_chip, AssembledContext,
    Budget, CheckpointRotateInput, ContextAssembleInput, RotationReason, StepBudgetInput,
    StepBudgetOutcome,
};
use crate::inference::{
    model_error_adjudicate_chip, step_entry_route_chip, step_output_adjudicate_chip,
    tool_batch_plan_chip, tool_result_reduce_chip, turn_finalize_chip, BackendKind,
    ExitContractPolicy, ExecutedToolItem, FinalDisposition, ModelErrorAdjudicateInput,
    ModelErrorDecision, StepEntryInput, StepEntryPlan, StepOutputAdjudicateInput,
    StepOutputDecision, ToolBatchCandidate, ToolBatchExecutionMode, ToolBatchPlanInput,
    ToolResultReduceInput, TurnCounters, TurnFinalizeInput, TurnFinalizePlan, TurnOp,
};
use crate::ports::{
    EncodedHttpRequest, EndpointSpec, Message, ModelStepOutput, Role, StepError, ToolCall,
    ToolResult, ToolSchema, TransientPromptSpec,
};
use crate::protocol::{encode_model_request_chip, ModelRequestEncodeInput};
use pipeline_runtime::ontology::CompositeChip;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, StepError>> + Send + 'a>>;

/// Turn-level configuration parameters supplied by the host for a single `InferenceEngine::run_turn`.
#[derive(Debug, Clone)]
pub struct TurnRunConfig {
    pub window_tokens: usize,
    pub threshold_percent: usize,
    pub checkpoint_interval_steps: usize,
    pub keep_recent_steps: usize,
    pub max_tool_output_chars: usize,
    pub spin_failure_threshold: u8,
    pub allow_client_4xx_retry: bool,
    pub is_shared_main_session: bool,
    pub retain_on_shared_idle: bool,
    pub cache_key: Option<String>,
    pub session_id: Option<String>,
    pub codex_instructions: Option<String>,
}

impl Default for TurnRunConfig {
    fn default() -> Self {
        Self {
            window_tokens: 128_000,
            threshold_percent: 85,
            checkpoint_interval_steps: 25,
            keep_recent_steps: 20,
            max_tool_output_chars: 24_000,
            spin_failure_threshold: 4,
            allow_client_4xx_retry: false,
            is_shared_main_session: false,
            retain_on_shared_idle: false,
            cache_key: None,
            session_id: None,
            codex_instructions: None,
        }
    }
}

/// Host authorization outcome for a single requested tool call.
#[derive(Debug, Clone)]
pub struct HostToolAuth {
    pub allowed: bool,
    pub readonly: bool,
    pub denial_message: Option<String>,
}

/// Structured side-effect events emitted by `InferenceEngine` during a turn.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    StepStarted {
        step_index: usize,
    },
    ModelCompleted {
        step_index: usize,
        output: ModelStepOutput,
    },
    CheckpointRotated {
        summary_text: String,
        retained_steps: usize,
        summarized_steps: usize,
    },
    ToolBatchCompleted {
        step_index: usize,
        results: Vec<ExecutedToolItem>,
        trace_labels: Vec<String>,
    },
    TurnEnded {
        plan: TurnFinalizePlan,
        messages: Vec<Message>,
    },
}

/// Minimal host capability boundary (only 7 narrow callbacks; zero god-object coupling).
pub trait InferenceHost: Send + Sync {
    /// Load initial slot & history inputs for `context_assemble_chip`.
    fn load_context(&self) -> HostFuture<'_, ContextAssembleInput>;

    /// Resolve active endpoint + tool schemas (re-invoked when failover switches providers).
    fn resolve_endpoint(
        &self,
        is_failover: bool,
        tried_endpoints: &[String],
    ) -> HostFuture<'_, (String, EndpointSpec, Vec<ToolSchema>, bool)>;

    /// Execute one encoded HTTP model request and return a complete folded step output.
    fn invoke_model<'a>(
        &'a self,
        encoded: EncodedHttpRequest,
        abort_rx: &'a mut watch::Receiver<bool>,
    ) -> HostFuture<'a, ModelStepOutput>;

    /// Authorize one tool call and report whether it is safe for parallel readonly execution.
    fn authorize_tool(&self, call: &ToolCall) -> HostToolAuth;

    /// Execute a single admitted tool call, returning `(ToolResult, optional_spill_path)`.
    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
        abort_rx: &'a mut watch::Receiver<bool>,
    ) -> HostFuture<'a, (ToolResult, Option<String>)>;

    /// Query host exit contract policy after the model produces plain text.
    fn exit_contract_policy(&self) -> ExitContractPolicy;

    /// Optional hook to build host-specific compaction instructions when checkpoint rotation triggers.
    fn build_compaction_instruction(&self, _reason: RotationReason) -> String {
        "正在执行上下文轮内压缩（Compaction）。请总结截至目前的事实、精确路径、命令与未完成下一步，不得调用工具。".to_string()
    }

    /// Observe/persist engine milestones (stream completion, checkpoint rotation, tool results, turn finish).
    fn on_event(&self, _event: EngineEvent) -> HostFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// Outcome returned when `InferenceEngine::run_turn` finishes or aborts.
#[derive(Debug, Clone)]
pub struct TurnRunOutcome {
    pub plan: TurnFinalizePlan,
    pub messages: Vec<Message>,
    pub counters: TurnCounters,
}

/// Generic multi-step inference turn driver backed by compiled pure Chips.
pub struct InferenceEngine<H> {
    host: Arc<H>,
}

impl<H: InferenceHost + 'static> InferenceEngine<H> {
    pub fn new(host: H) -> Self {
        Self {
            host: Arc::new(host),
        }
    }

    pub fn from_arc(host: Arc<H>) -> Self {
        Self { host }
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub async fn run_turn(
        &self,
        cfg: &TurnRunConfig,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<TurnRunOutcome, StepError> {
        let assemble_input = self.host.load_context().await?;
        let AssembledContext {
            mut messages,
            frozen_prefix_len,
            ..
        } = context_assemble_chip()
            .run(&(), assemble_input)
            .map_err(|e| StepError::new("context.assemble", e, false))?;

        let mut tried_endpoints: Vec<String> = Vec::new();
        let (ep_id, mut endpoint, tools, mut has_backup) =
            self.host.resolve_endpoint(false, &tried_endpoints).await?;
        tried_endpoints.push(ep_id);

        let mut committed = TurnCounters {
            tried_provider_count: 1,
            ..Default::default()
        };
        let mut transient_prompt: Option<TransientPromptSpec> = None;
        let mut tool_trace: Vec<String> = Vec::new();
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;
        let mut final_text = String::new();
        let mut failure_reason: Option<String> = None;
        let mut target_closed = false;

        'turn_loop: loop {
            let mut turn = committed;
            let entry = step_entry_route_chip()
                .run(
                    &(),
                    StepEntryInput {
                        phase: turn.phase,
                        backend: BackendKind::HttpProtocol,
                        external_prepared: false,
                        aborted: *abort_rx.borrow(),
                    },
                )
                .map_err(|e| StepError::new("turn.entry", e, false))?;

            if matches!(entry, StepEntryPlan::Abort) {
                let _ = turn.transition(TurnOp::Abort);
                committed = turn;
                break 'turn_loop;
            }

            turn.transition(TurnOp::CompactContext)
                .map_err(|e| StepError::new("turn.fsm", e, false))?;

            let steps_since_ckpt = messages[frozen_prefix_len.min(messages.len())..]
                .iter()
                .filter(|m| m.role == Role::Assistant)
                .count();
            let budget = Budget::new_with_threshold(
                cfg.window_tokens,
                cfg.threshold_percent,
                &endpoint,
                &tools,
            );
            let reminder = transient_prompt.as_ref().map(TransientPromptSpec::to_message);
            let budget_plan = step_budget_gate_chip()
                .run(
                    &(),
                    StepBudgetInput {
                        budget,
                        messages: messages.clone(),
                        extra_prompt: reminder.clone(),
                        resume_prompt: None,
                        deferred_tokens: 0,
                        already_folded_tokens: None,
                        steps_since_checkpoint: steps_since_ckpt,
                        interval_steps: cfg.checkpoint_interval_steps,
                    },
                )
                .map_err(|e| StepError::new("context.budget", e, false))?;

            let (outgoing_messages, outgoing_tools, rotation_meta) = match budget_plan.outcome {
                StepBudgetOutcome::RotateCheckpoint(_)
                | StepBudgetOutcome::NeedsFoldThenRecheck => {
                    let eff_reason = match budget_plan.outcome {
                        StepBudgetOutcome::RotateCheckpoint(r) => r,
                        _ => RotationReason::ContextThresholdExceeded,
                    };
                    let base_tokens = budget.tokens(&messages[..frozen_prefix_len.min(messages.len())]);
                    let rot_plan = checkpoint_rotate_chip()
                        .run(
                            &(),
                            CheckpointRotateInput {
                                messages: messages.clone(),
                                frozen_prefix_len,
                                live_base_len: messages.len(),
                                keep_recent_steps: cfg.keep_recent_steps,
                                reason: eff_reason,
                                window_tokens: cfg.window_tokens,
                                threshold_percent: cfg.threshold_percent,
                                endpoint: endpoint.clone(),
                                base_tokens_for_split: base_tokens,
                                directed_positions: Vec::new(),
                                compaction_instruction: self.host.build_compaction_instruction(eff_reason),
                            },
                        )
                        .map_err(|e| StepError::new("context.rotate", e, false))?;
                    if rot_plan.proceed_as_normal_step {
                        let mut m = messages.clone();
                        m.extend(reminder);
                        (m, tools.clone(), None)
                    } else {
                        (
                            rot_plan.summary_messages,
                            Vec::new(),
                            Some((
                                rot_plan.retained_tail,
                                rot_plan.retained_steps,
                                rot_plan.summarized_steps,
                            )),
                        )
                    }
                }
                StepBudgetOutcome::Proceed { .. } => {
                    let mut m = messages.clone();
                    m.extend(reminder);
                    (m, tools.clone(), None)
                }
            };

            let encoded = encode_model_request_chip()
                .run(
                    &(),
                    ModelRequestEncodeInput {
                        endpoint: endpoint.clone(),
                        messages: outgoing_messages,
                        tools: outgoing_tools,
                        stream: true,
                        cache_key: cfg.cache_key.clone(),
                        session_id: cfg.session_id.clone(),
                        sticky_turn_state: None,
                        codex_instructions: cfg.codex_instructions.clone(),
                        anthropic_version: None,
                    },
                )
                .map_err(|e| StepError::new("protocol.encode", e, false))?;

            turn.transition(TurnOp::CallModel)
                .map_err(|e| StepError::new("turn.fsm", e, false))?;
            self.host
                .on_event(EngineEvent::StepStarted {
                    step_index: turn.step_index,
                })
                .await?;

            if *abort_rx.borrow() {
                let _ = turn.transition(TurnOp::Abort);
                committed = turn;
                break 'turn_loop;
            }

            let step_res = self.host.invoke_model(encoded, abort_rx).await;
            let step_out = match step_res {
                Ok(out) => out,
                Err(err) => {
                    let err_dec = model_error_adjudicate_chip()
                        .run(
                            &(),
                            ModelErrorAdjudicateInput {
                                counters: turn,
                                error_code: err.code.clone(),
                                error_message: err.message.clone(),
                                retryable: err.retryable,
                                has_backup_provider: has_backup,
                                cancelled: *abort_rx.borrow(),
                                allow_client_4xx_retry: cfg.allow_client_4xx_retry,
                            },
                        )
                        .map_err(|e| StepError::new("turn.error_fsm", e, false))?;
                    match err_dec {
                        ModelErrorDecision::Abort => {
                            let _ = turn.transition(TurnOp::Abort);
                            committed = turn;
                            break 'turn_loop;
                        }
                        ModelErrorDecision::Retry { delay_secs } => {
                            turn.transition(TurnOp::Retry)
                                .map_err(|e| StepError::new("turn.retry", e, false))?;
                            if !wait_cancellable(Duration::from_secs(delay_secs), abort_rx).await {
                                let _ = turn.transition(TurnOp::Abort);
                                committed = turn;
                                break 'turn_loop;
                            }
                            committed = turn;
                            continue 'turn_loop;
                        }
                        ModelErrorDecision::Failover { delay_secs } => {
                            turn.transition(TurnOp::Failover)
                                .map_err(|e| StepError::new("turn.failover", e, false))?;
                            if !wait_cancellable(Duration::from_secs(delay_secs), abort_rx).await {
                                let _ = turn.transition(TurnOp::Abort);
                                committed = turn;
                                break 'turn_loop;
                            }
                            if let Ok((next_id, next_ep, _, next_backup)) =
                                self.host.resolve_endpoint(true, &tried_endpoints).await
                            {
                                endpoint = next_ep;
                                has_backup = next_backup;
                                if !tried_endpoints.contains(&next_id) {
                                    tried_endpoints.push(next_id);
                                    turn.tried_provider_count = tried_endpoints.len();
                                }
                            } else {
                                has_backup = false;
                            }
                            committed = turn;
                            continue 'turn_loop;
                        }
                        ModelErrorDecision::FailTerminal => {
                            let _ = turn.transition(TurnOp::Fail);
                            failure_reason = Some(err.to_string());
                            committed = turn;
                            break 'turn_loop;
                        }
                    }
                }
            };

            self.host
                .on_event(EngineEvent::ModelCompleted {
                    step_index: turn.step_index,
                    output: step_out.clone(),
                })
                .await?;

            // If this step executed a compaction summary request, rotate prefix & tail cleanly.
            if let Some((retained_tail, retained_steps, summarized_steps)) = rotation_meta {
                self.host
                    .on_event(EngineEvent::CheckpointRotated {
                        summary_text: step_out.text.clone(),
                        retained_steps,
                        summarized_steps,
                    })
                    .await?;
                messages.truncate(frozen_prefix_len.min(messages.len()));
                if !step_out.text.trim().is_empty() {
                    messages.push(Message::text(
                        Role::User,
                        format!(
                            "<current-checkpoint-handoff>\n{}\n</current-checkpoint-handoff>",
                            step_out.text
                        ),
                    ));
                }
                messages.extend(retained_tail);
                turn.transition(TurnOp::RotateCheckpoint)
                    .map_err(|e| StepError::new("turn.rotate", e, false))?;
                transient_prompt = None;
                committed = turn;
                continue 'turn_loop;
            }

            let out_dec = step_output_adjudicate_chip()
                .run(
                    &(),
                    StepOutputAdjudicateInput {
                        counters: turn,
                        has_tool_calls: !step_out.tool_calls.is_empty(),
                        has_text: !step_out.text.trim().is_empty(),
                        allow_failover_switch: has_backup && !turn.used_failover,
                        exit_policy: self.host.exit_contract_policy(),
                        empty_nudge_text: None,
                    },
                )
                .map_err(|e| StepError::new("turn.output_fsm", e, false))?;

            match out_dec {
                StepOutputDecision::TryFailoverOnEmptyResponse => {
                    turn.transition(TurnOp::SwitchEmpty)
                        .map_err(|e| StepError::new("turn.switch_empty", e, false))?;
                    if let Ok((next_id, next_ep, _, next_backup)) =
                        self.host.resolve_endpoint(true, &tried_endpoints).await
                    {
                        endpoint = next_ep;
                        has_backup = next_backup;
                        if !tried_endpoints.contains(&next_id) {
                            tried_endpoints.push(next_id);
                            turn.tried_provider_count = tried_endpoints.len();
                        }
                    } else {
                        has_backup = false;
                    }
                    committed = turn;
                    continue 'turn_loop;
                }
                StepOutputDecision::RetryEmptyResponse {
                    delay_secs,
                    append_nudge,
                    nudge_text,
                    ..
                } => {
                    turn.transition(TurnOp::Empty)
                        .map_err(|e| StepError::new("turn.empty", e, false))?;
                    if append_nudge {
                        transient_prompt = Some(TransientPromptSpec {
                            kind: "empty_response".into(),
                            content: nudge_text,
                        });
                    }
                    if !wait_cancellable(Duration::from_secs(delay_secs), abort_rx).await {
                        let _ = turn.transition(TurnOp::Abort);
                        committed = turn;
                        break 'turn_loop;
                    }
                    committed = turn;
                    continue 'turn_loop;
                }
                StepOutputDecision::FailTerminalEmptyResponse { max_retries } => {
                    let _ = turn.transition(TurnOp::Fail);
                    failure_reason = Some(format!(
                        "model returned empty responses {max_retries} consecutive times"
                    ));
                    committed = turn;
                    break 'turn_loop;
                }
                StepOutputDecision::NudgeExitContract { nudge_text, .. } => {
                    messages.push(Message::text(Role::Assistant, step_out.text));
                    transient_prompt = Some(TransientPromptSpec {
                        kind: "exit_contract".into(),
                        content: nudge_text,
                    });
                    turn.transition(TurnOp::Nudge)
                        .map_err(|e| StepError::new("turn.nudge", e, false))?;
                    committed = turn;
                    continue 'turn_loop;
                }
                StepOutputDecision::FailMissingExitContract { .. } => {
                    let _ = turn.transition(TurnOp::Fail);
                    failure_reason = Some("missing_exit_contract".to_string());
                    committed = turn;
                    break 'turn_loop;
                }
                StepOutputDecision::CompletePlainText => {
                    if !step_out.text.trim().is_empty() {
                        final_text = step_out.text.clone();
                        messages.push(Message::text(Role::Assistant, step_out.text));
                    }
                    let _ = transient_prompt.take();
                    target_closed = true;
                    turn.transition(TurnOp::Finish)
                        .map_err(|e| StepError::new("turn.finish", e, false))?;
                    let _ = turn.transition(TurnOp::Finalize);
                    committed = turn;
                    break 'turn_loop;
                }
                StepOutputDecision::ExecuteToolCalls => {
                    transient_prompt = None;
                    turn.transition(TurnOp::ExecuteTools)
                        .map_err(|e| StepError::new("turn.tools", e, false))?;
                    messages.push(Message {
                        role: Role::Assistant,
                        content: step_out.text,
                        images: Vec::new(),
                        tool_calls: step_out.tool_calls.clone(),
                        tool_call_id: None,
                    });

                    let candidates: Vec<ToolBatchCandidate> = step_out
                        .tool_calls
                        .into_iter()
                        .enumerate()
                        .map(|(index, call)| {
                            let auth = self.host.authorize_tool(&call);
                            ToolBatchCandidate {
                                index,
                                call,
                                allowed: auth.allowed,
                                readonly: auth.readonly,
                                denial_message: auth.denial_message,
                            }
                        })
                        .collect();

                    let batch_plan = tool_batch_plan_chip()
                        .run(&(), ToolBatchPlanInput { candidates })
                        .map_err(|e| StepError::new("tool.plan", e, false))?;

                    let mut raw_items: Vec<ExecutedToolItem> = batch_plan
                        .denied_results
                        .into_iter()
                        .map(|(index, res)| ExecutedToolItem {
                            index,
                            call: ToolCall {
                                call_id: res.call_id.clone(),
                                name: res.name.clone(),
                                arguments: Default::default(),
                            },
                            result: res,
                            duration_ms: 0,
                            spill_path: None,
                        })
                        .collect();

                    match batch_plan.mode {
                        ToolBatchExecutionMode::AllDenied => {}
                        ToolBatchExecutionMode::ParallelReadonly => {
                            let futs: Vec<_> = batch_plan
                                .authorized_calls
                                .into_iter()
                                .map(|(index, call)| {
                                    let host = Arc::clone(&self.host);
                                    let mut rx = abort_rx.clone();
                                    async move {
                                        let t0 = Instant::now();
                                        let res = host.execute_tool(&call, &mut rx).await;
                                        let dur = t0.elapsed().as_millis();
                                        (index, call, res, dur)
                                    }
                                })
                                .collect();
                            let joined = futures_join_all_vec(futs).await;
                            for (index, call, res, dur) in joined {
                                let (result, spill_path) = match res {
                                    Ok(pair) => pair,
                                    Err(err) => (
                                        ToolResult {
                                            call_id: call.call_id.clone(),
                                            name: call.name.clone(),
                                            ok: false,
                                            output: err.to_string(),
                                        },
                                        None,
                                    ),
                                };
                                raw_items.push(ExecutedToolItem {
                                    index,
                                    call,
                                    result,
                                    duration_ms: dur,
                                    spill_path,
                                });
                            }
                        }
                        ToolBatchExecutionMode::Sequential => {
                            for (index, call) in batch_plan.authorized_calls {
                                if *abort_rx.borrow() {
                                    raw_items.push(ExecutedToolItem {
                                        index,
                                        call: call.clone(),
                                        result: ToolResult {
                                            call_id: call.call_id.clone(),
                                            name: call.name.clone(),
                                            ok: false,
                                            output: "cancelled before execution".to_string(),
                                        },
                                        duration_ms: 0,
                                        spill_path: None,
                                    });
                                    continue;
                                }
                                let t0 = Instant::now();
                                let res = self.host.execute_tool(&call, abort_rx).await;
                                let dur = t0.elapsed().as_millis();
                                let (result, spill_path) = match res {
                                    Ok(pair) => pair,
                                    Err(err) => (
                                        ToolResult {
                                            call_id: call.call_id.clone(),
                                            name: call.name.clone(),
                                            ok: false,
                                            output: err.to_string(),
                                        },
                                        None,
                                    ),
                                };
                                raw_items.push(ExecutedToolItem {
                                    index,
                                    call,
                                    result,
                                    duration_ms: dur,
                                    spill_path,
                                });
                            }
                        }
                    }

                    let reduced = tool_result_reduce_chip()
                        .run(
                            &(),
                            ToolResultReduceInput {
                                results: raw_items.clone(),
                                prev_failed_tool: last_failed_tool.clone(),
                                prev_consecutive_failures: consecutive_tool_failures,
                                max_model_chars: cfg.max_tool_output_chars,
                                spin_failure_threshold: cfg.spin_failure_threshold,
                            },
                        )
                        .map_err(|e| StepError::new("tool.reduce", e, false))?;

                    last_failed_tool = reduced.last_failed_tool;
                    consecutive_tool_failures = reduced.consecutive_failures;
                    tool_trace.extend(reduced.trace_labels.clone());
                    messages.extend(reduced.paired_messages);

                    self.host
                        .on_event(EngineEvent::ToolBatchCompleted {
                            step_index: turn.step_index,
                            results: raw_items,
                            trace_labels: reduced.trace_labels,
                        })
                        .await?;

                    if let Some(spin_reason) = reduced.runaway_spin_reason {
                        let _ = turn.transition(TurnOp::Abort);
                        failure_reason = Some(spin_reason);
                        committed = turn;
                        break 'turn_loop;
                    }
                    if *abort_rx.borrow() {
                        let _ = turn.transition(TurnOp::Abort);
                        committed = turn;
                        break 'turn_loop;
                    }
                    turn.transition(TurnOp::ExecuteTools)
                        .map_err(|e| StepError::new("turn.next_step", e, false))?;
                    committed = turn;
                }
            }
        }

        let plan = turn_finalize_chip()
            .run(
                &(),
                TurnFinalizeInput {
                    final_phase: committed.phase,
                    target_closed_or_terminal: target_closed,
                    is_shared_main_session: cfg.is_shared_main_session,
                    retain_on_shared_idle: cfg.retain_on_shared_idle,
                    step_count: committed.step_index,
                    tool_trace,
                    final_text,
                    failure_reason: failure_reason.clone(),
                },
            )
            .map_err(|e| StepError::new("turn.finalize", e, false))?;

        self.host
            .on_event(EngineEvent::TurnEnded {
                plan: plan.clone(),
                messages: messages.clone(),
            })
            .await?;

        if plan.disposition == FinalDisposition::Failed {
            if let Some(reason) = failure_reason {
                return Err(StepError::new("turn.failed", reason, false));
            }
        }

        Ok(TurnRunOutcome {
            plan,
            messages,
            counters: committed,
        })
    }
}

async fn wait_cancellable(duration: Duration, abort_rx: &mut watch::Receiver<bool>) -> bool {
    if duration.is_zero() || *abort_rx.borrow() {
        return !*abort_rx.borrow();
    }
    let aborted = tokio::select! {
        biased;
        _ = abort_rx.wait_for(|v| *v) => true,
        _ = tokio::time::sleep(duration) => false,
    };
    !aborted && !*abort_rx.borrow()
}

async fn futures_join_all_vec<F, T>(futs: impl IntoIterator<Item = F>) -> Vec<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handles: Vec<tokio::task::JoinHandle<T>> =
        futs.into_iter().map(tokio::spawn).collect();
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(v) = h.await {
            out.push(v);
        }
    }
    out
}
