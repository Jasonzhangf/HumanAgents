//! Thin domain-agnostic async turn driver composing the compiled context, protocol, and inference chips.

use crate::context::{
    checkpoint_rotate_chip, context_assemble_chip, step_budget_gate_chip, AssembledContext,
    Budget, CheckpointRotateInput, CheckpointRotatePolicy, ContextAssembleInput,
    ContextAssemblePolicy, RotationReason, StepBudgetInput, StepBudgetOutcome, StepBudgetPolicy,
    DEFAULT_CHECKPOINT_ROTATE_POLICY, DEFAULT_CONTEXT_ASSEMBLE_POLICY, DEFAULT_STEP_BUDGET_POLICY,
};
use crate::inference::{
    model_error_adjudicate_chip, plan_tool_batch, route_step_entry, step_output_adjudicate_chip,
    tool_result_reduce_chip, ErrorAdjudicatePolicy, ExecutedToolItem, ExitContractPolicy,
    ModelErrorAdjudicateInput, ModelErrorDecision, OutputAdjudicatePolicy, StepEntryPlan,
    StepOutputAdjudicateInput, StepOutputDecision, ToolBatchCandidate, ToolBatchExecutionMode,
    ToolReducePolicy, ToolResultReduceInput, TurnCounters, TurnOp, TurnPhase,
    DEFAULT_ERROR_ADJUDICATE_POLICY, DEFAULT_OUTPUT_ADJUDICATE_POLICY, DEFAULT_TOOL_REDUCE_POLICY,
};
use crate::ports::{
    EncodedHttpRequest, EndpointSpec, Message, ModelStepOutput, Role, StepError, ToolCall,
    ToolResult, ToolSchema, TransientPromptSpec,
};
use crate::protocol::{
    encode_model_request, ModelRequestEncodeInput, ProtocolEncodePolicy,
    DEFAULT_PROTOCOL_ENCODE_POLICY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, StepError>> + Send + 'a>>;

/// Final disposition produced when a turn completes, aborts, or fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FinalDisposition {
    Completed,
    Aborted,
    Failed,
}

/// Summary outcome produced when `InferenceEngine::run_turn` exits its step loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFinalizePlan {
    pub disposition: FinalDisposition,
    pub retain_warm_context: bool,
    pub step_count: usize,
    pub tool_trace: Vec<String>,
    pub final_text: String,
    pub failure_reason: Option<String>,
}

fn default_retain_warm_context(is_shared_main_session: bool, retain_on_shared_idle: bool) -> bool {
    !is_shared_main_session || retain_on_shared_idle
}

fn finalize_turn_outcome(
    policies: &InferenceEnginePolicies,
    final_phase: TurnPhase,
    target_closed_or_terminal: bool,
    cfg: &TurnRunConfig,
    step_count: usize,
    tool_trace: Vec<String>,
    final_text: String,
    failure_reason: Option<String>,
) -> TurnFinalizePlan {
    let disposition = if final_phase == TurnPhase::Aborted {
        FinalDisposition::Aborted
    } else if failure_reason.is_some()
        || final_phase == TurnPhase::Failed
        || !target_closed_or_terminal
    {
        FinalDisposition::Failed
    } else {
        FinalDisposition::Completed
    };
    let retain_warm_context =
        (policies.retain_shared_idle)(cfg.is_shared_main_session, cfg.retain_on_shared_idle);
    TurnFinalizePlan {
        disposition,
        retain_warm_context,
        step_count,
        tool_trace,
        final_text,
        failure_reason,
    }
}

/// Bundled cold read-only policies consumed by `InferenceEngine`.
#[derive(Debug, Clone, Copy)]
pub struct InferenceEnginePolicies {
    pub context_assemble: &'static ContextAssemblePolicy,
    pub step_budget: &'static StepBudgetPolicy,
    pub checkpoint_rotate: &'static CheckpointRotatePolicy,
    pub protocol_encode: &'static ProtocolEncodePolicy,
    pub output_adjudicate: &'static OutputAdjudicatePolicy,
    pub error_adjudicate: &'static ErrorAdjudicatePolicy,
    pub tool_reduce: &'static ToolReducePolicy,
    pub checkpoint_handoff_open: &'static str,
    pub checkpoint_handoff_close: &'static str,
    pub retain_shared_idle: fn(bool, bool) -> bool,
}

impl Default for InferenceEnginePolicies {
    fn default() -> Self {
        Self {
            context_assemble: &DEFAULT_CONTEXT_ASSEMBLE_POLICY,
            step_budget: &DEFAULT_STEP_BUDGET_POLICY,
            checkpoint_rotate: &DEFAULT_CHECKPOINT_ROTATE_POLICY,
            protocol_encode: &DEFAULT_PROTOCOL_ENCODE_POLICY,
            output_adjudicate: &DEFAULT_OUTPUT_ADJUDICATE_POLICY,
            error_adjudicate: &DEFAULT_ERROR_ADJUDICATE_POLICY,
            tool_reduce: &DEFAULT_TOOL_REDUCE_POLICY,
            checkpoint_handoff_open: "<current-checkpoint-handoff>\n",
            checkpoint_handoff_close: "\n</current-checkpoint-handoff>",
            retain_shared_idle: default_retain_warm_context,
        }
    }
}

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
        trace_labels: Vec<String>,
    },
    TurnEnded {
        plan: TurnFinalizePlan,
    },
}

/// Minimal host capability boundary (only narrow callbacks; zero god-object coupling).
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
        "Context compaction triggered. Summarize verified facts, exact paths, commands, and pending next steps without calling tools.".to_string()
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
    policies: InferenceEnginePolicies,
}

impl<H: InferenceHost + 'static> InferenceEngine<H> {
    pub fn new(host: H) -> Self {
        Self::with_policies(host, InferenceEnginePolicies::default())
    }

    pub fn with_policies(host: H, policies: InferenceEnginePolicies) -> Self {
        Self {
            host: Arc::new(host),
            policies,
        }
    }

    pub fn from_arc(host: Arc<H>) -> Self {
        Self::from_arc_with_policies(host, InferenceEnginePolicies::default())
    }

    pub fn from_arc_with_policies(host: Arc<H>, policies: InferenceEnginePolicies) -> Self {
        Self { host, policies }
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn policies(&self) -> &InferenceEnginePolicies {
        &self.policies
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
            .run(self.policies.context_assemble, assemble_input)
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
            let entry = route_step_entry(turn.phase, false, false, *abort_rx.borrow())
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
            let budget = Budget::new_with_policy(
                self.policies.step_budget,
                cfg.window_tokens,
                cfg.threshold_percent,
                &endpoint,
                &tools,
            );
            let reminder = transient_prompt.as_ref().map(TransientPromptSpec::to_message);
            let budget_plan = step_budget_gate_chip()
                .run(
                    self.policies.step_budget,
                    StepBudgetInput {
                        budget,
                        messages: &messages,
                        extra_prompt: reminder.as_ref(),
                        resume_prompt: None,
                        deferred_tokens: 0,
                        already_folded_tokens: None,
                        steps_since_checkpoint: steps_since_ckpt,
                        interval_steps: cfg.checkpoint_interval_steps,
                        premeasured_tokens: None,
                    },
                )
                .map_err(|e| StepError::new("context.budget", e, false))?;

            let mut rotation_meta: Option<(Vec<Message>, Vec<Message>, usize, usize)> = None;
            let encoded = match budget_plan.outcome {
                StepBudgetOutcome::RotateCheckpoint(_)
                | StepBudgetOutcome::NeedsFoldThenRecheck => {
                    let eff_reason = match budget_plan.outcome {
                        StepBudgetOutcome::RotateCheckpoint(r) => r,
                        _ => RotationReason::ContextThresholdExceeded,
                    };
                    let base_tokens = budget.tokens_with_prompt_and_policy(
                        self.policies.step_budget,
                        &messages[..frozen_prefix_len.min(messages.len())],
                        None,
                    );
                    let live_base_len = messages.len();
                    let rot_plan = checkpoint_rotate_chip()
                        .run(
                            self.policies.checkpoint_rotate,
                            CheckpointRotateInput {
                                messages: std::mem::take(&mut messages),
                                frozen_prefix_len,
                                live_base_len,
                                keep_recent_steps: cfg.keep_recent_steps,
                                reason: eff_reason,
                                window_tokens: cfg.window_tokens,
                                threshold_percent: cfg.threshold_percent,
                                endpoint: endpoint.clone(),
                                base_tokens_for_split: base_tokens,
                                directed_positions: Vec::new(),
                                compaction_instruction: self
                                    .host
                                    .build_compaction_instruction(eff_reason),
                            },
                        )
                        .map_err(|e| StepError::new("context.rotate", e, false))?;
                    if rot_plan.proceed_as_normal_step {
                        messages = rot_plan.summary_messages;
                        encode_with_optional_reminder(
                            self.policies.protocol_encode,
                            &endpoint,
                            &mut messages,
                            &tools,
                            reminder,
                            cfg,
                        )?
                    } else {
                        let enc = encode_model_request(
                            self.policies.protocol_encode,
                            ModelRequestEncodeInput {
                                endpoint: &endpoint,
                                messages: &rot_plan.summary_messages,
                                tools: &[],
                                stream: true,
                                cache_key: cfg.cache_key.as_deref(),
                                session_id: cfg.session_id.as_deref(),
                                sticky_turn_state: None,
                                codex_instructions: cfg.codex_instructions.as_deref(),
                                anthropic_version: None,
                            },
                        )
                        .map_err(|e| StepError::new("protocol.encode", e, false))?;
                        rotation_meta = Some((
                            rot_plan.summary_messages,
                            rot_plan.retained_tail,
                            rot_plan.retained_steps,
                            rot_plan.summarized_steps,
                        ));
                        enc
                    }
                }
                StepBudgetOutcome::Proceed { .. } => encode_with_optional_reminder(
                    self.policies.protocol_encode,
                    &endpoint,
                    &mut messages,
                    &tools,
                    reminder,
                    cfg,
                )?,
            };

            turn.transition(TurnOp::CallModel)
                .map_err(|e| StepError::new("turn.fsm", e, false))?;
            self.host
                .on_event(EngineEvent::StepStarted {
                    step_index: turn.step_index,
                })
                .await?;

            if *abort_rx.borrow() {
                restore_rotated_messages_on_interrupt(
                    &mut messages,
                    rotation_meta,
                    frozen_prefix_len,
                );
                let _ = turn.transition(TurnOp::Abort);
                committed = turn;
                break 'turn_loop;
            }

            let step_res = self.host.invoke_model(encoded, abort_rx).await;
            let step_out = match step_res {
                Ok(out) => out,
                Err(err) => {
                    restore_rotated_messages_on_interrupt(
                        &mut messages,
                        rotation_meta,
                        frozen_prefix_len,
                    );
                    let err_dec = model_error_adjudicate_chip()
                        .run(
                            self.policies.error_adjudicate,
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
            if let Some((mut summary_messages, retained_tail, retained_steps, summarized_steps)) =
                rotation_meta
            {
                self.host
                    .on_event(EngineEvent::CheckpointRotated {
                        summary_text: step_out.text.clone(),
                        retained_steps,
                        summarized_steps,
                    })
                    .await?;
                summary_messages.truncate(frozen_prefix_len.min(summary_messages.len()));
                if !step_out.text.trim().is_empty() {
                    summary_messages.push(Message::text(
                        Role::User,
                        format!(
                            "{}{}{}",
                            self.policies.checkpoint_handoff_open,
                            step_out.text,
                            self.policies.checkpoint_handoff_close,
                        ),
                    ));
                }
                summary_messages.extend(retained_tail);
                messages = summary_messages;
                turn.transition(TurnOp::RotateCheckpoint)
                    .map_err(|e| StepError::new("turn.rotate", e, false))?;
                transient_prompt = None;
                committed = turn;
                continue 'turn_loop;
            }

            let out_dec = step_output_adjudicate_chip()
                .run(
                    self.policies.output_adjudicate,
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
                    let candidates: Vec<ToolBatchCandidate> = step_out
                        .tool_calls
                        .iter()
                        .enumerate()
                        .map(|(index, call)| {
                            let auth = self.host.authorize_tool(call);
                            ToolBatchCandidate {
                                index,
                                call: call.clone(),
                                allowed: auth.allowed,
                                readonly: auth.readonly,
                                denial_message: auth.denial_message,
                            }
                        })
                        .collect();
                    messages.push(Message {
                        role: Role::Assistant,
                        content: step_out.text,
                        images: Vec::new(),
                        tool_calls: step_out.tool_calls,
                        tool_call_id: None,
                    });

                    let batch_plan = plan_tool_batch(candidates)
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
                            self.policies.tool_reduce,
                            ToolResultReduceInput {
                                results: raw_items,
                                prev_failed_tool: last_failed_tool.take(),
                                prev_consecutive_failures: consecutive_tool_failures,
                                max_model_chars: Some(cfg.max_tool_output_chars),
                                spin_failure_threshold: Some(cfg.spin_failure_threshold),
                            },
                        )
                        .map_err(|e| StepError::new("tool.reduce", e, false))?;

                    last_failed_tool = reduced.last_failed_tool;
                    consecutive_tool_failures = reduced.consecutive_failures;
                    tool_trace.extend(reduced.trace_labels.iter().cloned());
                    messages.extend(reduced.paired_messages);

                    self.host
                        .on_event(EngineEvent::ToolBatchCompleted {
                            step_index: turn.step_index,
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

        let plan = finalize_turn_outcome(
            &self.policies,
            committed.phase,
            target_closed,
            cfg,
            committed.step_index,
            tool_trace,
            final_text,
            failure_reason.clone(),
        );

        self.host
            .on_event(EngineEvent::TurnEnded { plan: plan.clone() })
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

fn encode_with_optional_reminder(
    policy: &ProtocolEncodePolicy,
    endpoint: &EndpointSpec,
    messages: &mut Vec<Message>,
    tools: &[ToolSchema],
    reminder: Option<Message>,
    cfg: &TurnRunConfig,
) -> Result<EncodedHttpRequest, StepError> {
    let pushed = reminder.is_some();
    if let Some(msg) = reminder {
        messages.push(msg);
    }
    let res = encode_model_request(
        policy,
        ModelRequestEncodeInput {
            endpoint,
            messages,
            tools,
            stream: true,
            cache_key: cfg.cache_key.as_deref(),
            session_id: cfg.session_id.as_deref(),
            sticky_turn_state: None,
            codex_instructions: cfg.codex_instructions.as_deref(),
            anthropic_version: None,
        },
    )
    .map_err(|e| StepError::new("protocol.encode", e, false));
    if pushed {
        let _ = messages.pop();
    }
    res
}

fn restore_rotated_messages_on_interrupt(
    messages: &mut Vec<Message>,
    rotation_meta: Option<(Vec<Message>, Vec<Message>, usize, usize)>,
    frozen_prefix_len: usize,
) {
    if let Some((mut summary_messages, retained_tail, _, _)) = rotation_meta {
        if summary_messages.len() > frozen_prefix_len {
            let _ = summary_messages.pop();
        }
        summary_messages.extend(retained_tail);
        *messages = summary_messages;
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
