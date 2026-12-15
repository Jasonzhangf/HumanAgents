//! Table-driven inference turn FSM, retry/error classification, and step adjudication chips.

use crate::table_util::select;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_BACKOFF_MS: u64 = 60_000;
pub const MAX_TRANSIENT_RETRIES: usize = 10;
pub const TRANSIENT_RETRIES_BEFORE_FAILOVER: usize = 3;
pub const MAX_EMPTY_RESPONSE_RETRIES: u8 = EMPTY_RETRIES.len() as u8;
pub const MAX_AUTHORITY_NUDGES: u8 = 2;

pub const DEFAULT_EMPTY_RESPONSE_NUDGE: &str = "你上一轮返回了空响应（无正文且无工具调用），严禁在未完成目标时静默停止。请立即继续调用工具完成本轮任务，或调用合法结束工具收口。";
pub const DEFAULT_EXIT_CONTRACT_NUDGE: &str = "当前任务尚未通过合法工具收口，不能仅靠纯文本停下来。请继续调用工具完成目标或调用合法收口工具。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    #[default]
    Preparing,
    CallingModel,
    ExecutingTools,
    RecoveringEmptyResponse,
    NudgingExitContract,
    FailingOver,
    Finalizing,
    Done,
    Failed,
    Aborted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOp {
    Empty,
    SwitchEmpty,
    Retry,
    Finish,
    Abort,
    Fail,
    CompactContext,
    RotateCheckpoint,
    CallModel,
    ExecuteTools,
    Nudge,
    Failover,
    Finalize,
}

pub const TURN_TRANSITIONS: &[(TurnPhase, TurnOp, TurnPhase)] = &[
    (TurnPhase::CallingModel, TurnOp::ExecuteTools, TurnPhase::ExecutingTools),
    (TurnPhase::CallingModel, TurnOp::Empty, TurnPhase::RecoveringEmptyResponse),
    (TurnPhase::CallingModel, TurnOp::SwitchEmpty, TurnPhase::FailingOver),
    (TurnPhase::CallingModel, TurnOp::Failover, TurnPhase::FailingOver),
    (TurnPhase::CallingModel, TurnOp::Retry, TurnPhase::CallingModel),
    (TurnPhase::CallingModel, TurnOp::Nudge, TurnPhase::NudgingExitContract),
    (TurnPhase::CallingModel, TurnOp::Finish, TurnPhase::Finalizing),
    (TurnPhase::ExecutingTools, TurnOp::Finish, TurnPhase::Finalizing),
    (TurnPhase::Preparing, TurnOp::Fail, TurnPhase::Failed),
    (TurnPhase::CallingModel, TurnOp::Fail, TurnPhase::Failed),
    (TurnPhase::FailingOver, TurnOp::Fail, TurnPhase::Failed),
    (TurnPhase::RecoveringEmptyResponse, TurnOp::Fail, TurnPhase::Failed),
    (TurnPhase::NudgingExitContract, TurnOp::Fail, TurnPhase::Failed),
    (TurnPhase::Preparing, TurnOp::Abort, TurnPhase::Aborted),
    (TurnPhase::CallingModel, TurnOp::Abort, TurnPhase::Aborted),
    (TurnPhase::ExecutingTools, TurnOp::Abort, TurnPhase::Aborted),
    (TurnPhase::FailingOver, TurnOp::Abort, TurnPhase::Aborted),
    (TurnPhase::RecoveringEmptyResponse, TurnOp::Abort, TurnPhase::Aborted),
    (TurnPhase::NudgingExitContract, TurnOp::Abort, TurnPhase::Aborted),
    (TurnPhase::RecoveringEmptyResponse, TurnOp::CompactContext, TurnPhase::RecoveringEmptyResponse),
    (TurnPhase::NudgingExitContract, TurnOp::CompactContext, TurnPhase::NudgingExitContract),
    (TurnPhase::FailingOver, TurnOp::CompactContext, TurnPhase::FailingOver),
    (TurnPhase::Preparing, TurnOp::CompactContext, TurnPhase::Preparing),
    (TurnPhase::CallingModel, TurnOp::CompactContext, TurnPhase::CallingModel),
    (TurnPhase::Preparing, TurnOp::CallModel, TurnPhase::CallingModel),
    (TurnPhase::CallingModel, TurnOp::CallModel, TurnPhase::CallingModel),
    (TurnPhase::RecoveringEmptyResponse, TurnOp::CallModel, TurnPhase::CallingModel),
    (TurnPhase::NudgingExitContract, TurnOp::CallModel, TurnPhase::CallingModel),
    (TurnPhase::FailingOver, TurnOp::CallModel, TurnPhase::CallingModel),
    (TurnPhase::CallingModel, TurnOp::RotateCheckpoint, TurnPhase::Preparing),
    (TurnPhase::ExecutingTools, TurnOp::ExecuteTools, TurnPhase::Preparing),
    (TurnPhase::Finalizing, TurnOp::Finalize, TurnPhase::Done),
    (TurnPhase::Done, TurnOp::Finalize, TurnPhase::Done),
    (TurnPhase::Failed, TurnOp::Finalize, TurnPhase::Failed),
    (TurnPhase::Aborted, TurnOp::Finalize, TurnPhase::Aborted),
    (TurnPhase::Unknown, TurnOp::Finalize, TurnPhase::Failed),
];

pub fn evaluate_turn_transition(from: TurnPhase, op: TurnOp) -> Result<TurnPhase, String> {
    select(TURN_TRANSITIONS, |(f, o, _)| *f == from && *o == op)
        .map(|(_, _, to)| *to)
        .ok_or_else(|| format!("illegal turn transition: phase={from:?}, op={op:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryBudget {
    pub used: usize,
    pub limit: usize,
}

impl Default for RetryBudget {
    fn default() -> Self {
        Self {
            used: 0,
            limit: MAX_TRANSIENT_RETRIES,
        }
    }
}

impl RetryBudget {
    pub fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }

    pub fn used(&self) -> usize {
        self.used
    }

    pub fn exhausted(&self) -> bool {
        self.used >= self.limit
    }

    pub fn consume(&mut self) -> Option<usize> {
        self.admit(true)
    }

    pub fn admit(&mut self, retryable: bool) -> Option<usize> {
        const ADMITTED: &[(bool, bool)] = &[(true, false)];
        appsdk_table_engine::authorize(
            ADMITTED,
            |row| *row == (retryable, self.exhausted()),
            |_| true,
            "retry denied",
            |_| Ok(()),
        )
        .ok()?;
        self.used += 1;
        Some(self.used)
    }
}

pub fn compute_backoff_delay_ms(
    attempt: usize,
    base_delay_ms: u64,
    max_delay_ms: u64,
    jitter_seed: u64,
) -> u64 {
    let shift = attempt.saturating_sub(1).min(6) as u32;
    let raw_ms = base_delay_ms
        .saturating_mul(1u64 << shift)
        .min(max_delay_ms.max(1));
    let jitter_pct = 80 + (jitter_seed % 41);
    (raw_ms.saturating_mul(jitter_pct) / 100).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TurnCounters {
    pub phase: TurnPhase,
    pub retry_budget: RetryBudget,
    pub step_retries: usize,
    pub step_index: usize,
    pub empty_nudge_count: u8,
    pub authority_nudge_count: u8,
    pub used_failover: bool,
    pub tried_provider_count: usize,
}

impl TurnCounters {
    pub fn request_index(&self) -> usize {
        self.step_index
            + usize::from(matches!(
                self.phase,
                TurnPhase::Preparing | TurnPhase::NudgingExitContract
            ))
    }

    pub fn transition(&mut self, op: TurnOp) -> Result<(), String> {
        let next = evaluate_turn_transition(self.phase, op)?;
        match op {
            TurnOp::Retry | TurnOp::Failover => {
                self.retry_budget
                    .consume()
                    .ok_or_else(|| "transient retry budget exhausted".to_string())?;
                self.step_retries += 1;
                self.used_failover |= op == TurnOp::Failover;
            }
            TurnOp::SwitchEmpty => {
                self.used_failover = true;
                self.empty_nudge_count = 0;
            }
            TurnOp::Empty => self.empty_nudge_count += 1,
            TurnOp::RotateCheckpoint => self.step_retries = 0,
            TurnOp::ExecuteTools | TurnOp::Nudge | TurnOp::Finish => {
                self.empty_nudge_count = 0;
                self.step_retries = 0;
                self.authority_nudge_count = if op == TurnOp::Nudge {
                    self.authority_nudge_count + 1
                } else {
                    0
                };
            }
            TurnOp::CallModel => self.step_index = self.request_index(),
            TurnOp::CompactContext | TurnOp::Abort | TurnOp::Fail | TurnOp::Finalize => {}
        }
        self.phase = next;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Aborted,
    Transient,
    RateLimit,
    Client4xx,
    NonRetryableConfig,
    ToolFailure,
}

pub fn classify_error_kind(code: &str, message: &str) -> ErrorKind {
    let c = code.trim().to_ascii_lowercase();
    let m = message.trim().to_ascii_lowercase();
    if c == "task.aborted" || c.contains("abort") {
        return ErrorKind::Aborted;
    }
    if c == "provider.429" || m.contains("rate limit") || m.contains("429") {
        return ErrorKind::RateLimit;
    }
    if c == "provider.401"
        || c == "provider.403"
        || c == "provider.404"
        || c == "context.budget"
        || c == "provider.config"
    {
        return ErrorKind::NonRetryableConfig;
    }
    if c.starts_with("provider.4") {
        return ErrorKind::Client4xx;
    }
    if c.starts_with("tool.") {
        return ErrorKind::ToolFailure;
    }
    ErrorKind::Transient
}

const EMPTY_RETRIES: &[(usize, (u64, bool))] = &[
    (0, (1, true)),
    (1, (2, false)),
    (2, (4, true)),
    (3, (6, false)),
    (4, (8, false)),
];

/// Host-supplied exit contract policy evaluated when the model returns plain text without tool calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitContractPolicy {
    AllowPlainText,
    RequireContract {
        nudge_text: String,
        for_worker: bool,
    },
}

// ---------------------------------------------------------------------------
// 1. StepEntryRouteChip: ValidateTurnEntryGuard -> ResolveStepEntryRoute
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    HttpProtocol,
    ExternalRunner,
}

#[derive(Debug, Clone)]
pub struct StepEntryInput {
    pub phase: TurnPhase,
    pub backend: BackendKind,
    pub external_prepared: bool,
    pub aborted: bool,
}

#[derive(Debug, Clone)]
pub struct ValidatedTurnEntry {
    pub phase: TurnPhase,
    pub backend: BackendKind,
    pub external_prepared: bool,
    pub aborted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepEntryPlan {
    Abort,
    PrepareHttpAndCallModel,
    ExternalPrepareAndRun,
    ExternalRunPrepared,
}

fn validate_turn_entry_guard(_: &(), input: StepEntryInput) -> Result<ValidatedTurnEntry, String> {
    if matches!(
        input.phase,
        TurnPhase::Done | TurnPhase::Failed | TurnPhase::Aborted | TurnPhase::Unknown
    ) {
        return Err(format!("cannot enter step in terminal phase {:?}", input.phase));
    }
    Ok(ValidatedTurnEntry {
        phase: input.phase,
        backend: input.backend,
        external_prepared: input.external_prepared,
        aborted: input.aborted,
    })
}

fn resolve_step_entry_route(_: &(), entry: ValidatedTurnEntry) -> Result<StepEntryPlan, String> {
    if entry.aborted {
        return Ok(StepEntryPlan::Abort);
    }
    match (entry.backend, entry.external_prepared) {
        (BackendKind::HttpProtocol, _) => Ok(StepEntryPlan::PrepareHttpAndCallModel),
        (BackendKind::ExternalRunner, false) => Ok(StepEntryPlan::ExternalPrepareAndRun),
        (BackendKind::ExternalRunner, true) => Ok(StepEntryPlan::ExternalRunPrepared),
    }
}

/// Compile-time wired step entry router chip.
#[compile_chips(typed)]
pub fn step_entry_route_chip() -> impl CompositeChip<(), StepEntryInput, StepEntryPlan> {
    StaticChain::bind_chips(
        "StepEntryRoute",
        "step_entry_input",
        "step_entry_plan",
        [
            Chip::new(
                "ValidateTurnEntryGuard",
                "step_entry_input",
                "validated_turn_entry",
                Effect::Pure,
                validate_turn_entry_guard,
            ),
            Chip::new(
                "ResolveStepEntryRoute",
                "validated_turn_entry",
                "step_entry_plan",
                Effect::Pure,
                resolve_step_entry_route,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. StepOutputAdjudicateChip: ClassifyModelOutput -> EvaluateExitAndRetryPolicy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StepOutputAdjudicateInput {
    pub counters: TurnCounters,
    pub has_tool_calls: bool,
    pub has_text: bool,
    pub allow_failover_switch: bool,
    pub exit_policy: ExitContractPolicy,
    pub empty_nudge_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawOutputKind {
    HasToolCalls,
    EmptyTryFailover,
    EmptyRetry,
    PlainText,
}

#[derive(Debug, Clone)]
pub struct ClassifiedModelOutput {
    pub input: StepOutputAdjudicateInput,
    pub kind: RawOutputKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutputDecision {
    ExecuteToolCalls,
    TryFailoverOnEmptyResponse,
    RetryEmptyResponse {
        next_empty_count: u8,
        delay_secs: u64,
        append_nudge: bool,
        nudge_text: String,
    },
    FailTerminalEmptyResponse {
        max_retries: u8,
    },
    NudgeExitContract {
        next_authority_count: u8,
        for_worker: bool,
        nudge_text: String,
    },
    FailMissingExitContract {
        for_worker: bool,
    },
    CompletePlainText,
}

fn classify_model_output(
    _: &(),
    input: StepOutputAdjudicateInput,
) -> Result<ClassifiedModelOutput, String> {
    let kind = if input.has_tool_calls {
        RawOutputKind::HasToolCalls
    } else if !input.has_text
        && input.counters.empty_nudge_count >= 2
        && input.allow_failover_switch
    {
        RawOutputKind::EmptyTryFailover
    } else if !input.has_text {
        RawOutputKind::EmptyRetry
    } else {
        RawOutputKind::PlainText
    };
    Ok(ClassifiedModelOutput { input, kind })
}

fn evaluate_exit_and_retry_policy(
    _: &(),
    classified: ClassifiedModelOutput,
) -> Result<StepOutputDecision, String> {
    let inp = classified.input;
    match classified.kind {
        RawOutputKind::HasToolCalls => Ok(StepOutputDecision::ExecuteToolCalls),
        RawOutputKind::EmptyTryFailover => Ok(StepOutputDecision::TryFailoverOnEmptyResponse),
        RawOutputKind::EmptyRetry => {
            let nudge_text = inp
                .empty_nudge_text
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_EMPTY_RESPONSE_NUDGE.to_string());
            match select(EMPTY_RETRIES, |r| {
                r.0 == inp.counters.empty_nudge_count as usize
            })
            .map(|r| r.1)
            {
                Some((delay_secs, append_nudge)) => Ok(StepOutputDecision::RetryEmptyResponse {
                    next_empty_count: inp.counters.empty_nudge_count + 1,
                    delay_secs,
                    append_nudge,
                    nudge_text,
                }),
                None => Ok(StepOutputDecision::FailTerminalEmptyResponse {
                    max_retries: MAX_EMPTY_RESPONSE_RETRIES,
                }),
            }
        }
        RawOutputKind::PlainText => match inp.exit_policy {
            ExitContractPolicy::AllowPlainText => Ok(StepOutputDecision::CompletePlainText),
            ExitContractPolicy::RequireContract {
                nudge_text,
                for_worker,
            } => {
                if inp.counters.authority_nudge_count >= MAX_AUTHORITY_NUDGES {
                    Ok(StepOutputDecision::FailMissingExitContract { for_worker })
                } else {
                    Ok(StepOutputDecision::NudgeExitContract {
                        next_authority_count: inp.counters.authority_nudge_count + 1,
                        for_worker,
                        nudge_text: if nudge_text.trim().is_empty() {
                            DEFAULT_EXIT_CONTRACT_NUDGE.to_string()
                        } else {
                            nudge_text
                        },
                    })
                }
            }
        },
    }
}

/// Compile-time wired chip for adjudicating model outputs (tools vs empty retry vs failover vs exit contract).
#[compile_chips(typed)]
pub fn step_output_adjudicate_chip(
) -> impl CompositeChip<(), StepOutputAdjudicateInput, StepOutputDecision> {
    StaticChain::bind_chips(
        "StepOutputAdjudicate",
        "step_output_adjudicate_input",
        "step_output_decision",
        [
            Chip::new(
                "ClassifyModelOutput",
                "step_output_adjudicate_input",
                "classified_model_output",
                Effect::Pure,
                classify_model_output,
            ),
            Chip::new(
                "EvaluateExitAndRetryPolicy",
                "classified_model_output",
                "step_output_decision",
                Effect::Pure,
                evaluate_exit_and_retry_policy,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. ModelErrorAdjudicateChip: ClassifyModelError -> EvaluateRetryAndFailoverPolicy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ModelErrorAdjudicateInput {
    pub counters: TurnCounters,
    pub error_code: String,
    pub error_message: String,
    pub retryable: bool,
    pub has_backup_provider: bool,
    pub cancelled: bool,
    pub allow_client_4xx_retry: bool,
}

#[derive(Debug, Clone)]
pub struct ClassifiedModelError {
    pub input: ModelErrorAdjudicateInput,
    pub kind: ErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelErrorDecision {
    Abort,
    Retry { delay_secs: u64 },
    Failover { delay_secs: u64 },
    FailTerminal,
}

fn classify_model_error_step(
    _: &(),
    input: ModelErrorAdjudicateInput,
) -> Result<ClassifiedModelError, String> {
    let kind = classify_error_kind(&input.error_code, &input.error_message);
    Ok(ClassifiedModelError { input, kind })
}

fn evaluate_retry_and_failover_policy(
    _: &(),
    classified: ClassifiedModelError,
) -> Result<ModelErrorDecision, String> {
    let inp = &classified.input;
    if inp.cancelled || classified.kind == ErrorKind::Aborted {
        return Ok(ModelErrorDecision::Abort);
    }
    if inp.counters.retry_budget.exhausted()
        || matches!(
            classified.kind,
            ErrorKind::NonRetryableConfig | ErrorKind::ToolFailure
        )
    {
        return Ok(ModelErrorDecision::FailTerminal);
    }
    let switch_threshold = if inp.counters.used_failover {
        MAX_TRANSIENT_RETRIES
    } else {
        TRANSIENT_RETRIES_BEFORE_FAILOVER
    };
    let switch_due = inp.counters.step_retries >= switch_threshold;
    let client_4xx_retryable = inp.allow_client_4xx_retry
        && classified.kind == ErrorKind::Client4xx
        && inp.counters.step_retries < TRANSIENT_RETRIES_BEFORE_FAILOVER;
    let effective_retryable = inp.retryable || client_4xx_retryable;
    if switch_due && inp.has_backup_provider {
        return Ok(ModelErrorDecision::Failover { delay_secs: 2 });
    }
    if effective_retryable {
        let shift = (inp.counters.retry_budget.used as u32).min(4);
        let delay_secs = (2u64.saturating_mul(1u64 << shift)).min(30);
        return Ok(ModelErrorDecision::Retry { delay_secs });
    }
    if inp.has_backup_provider {
        return Ok(ModelErrorDecision::Failover { delay_secs: 2 });
    }
    Ok(ModelErrorDecision::FailTerminal)
}

/// Compile-time wired chip for model error classification, backoff retry, and backup provider failover.
#[compile_chips(typed)]
pub fn model_error_adjudicate_chip(
) -> impl CompositeChip<(), ModelErrorAdjudicateInput, ModelErrorDecision> {
    StaticChain::bind_chips(
        "ModelErrorAdjudicate",
        "model_error_adjudicate_input",
        "model_error_decision",
        [
            Chip::new(
                "ClassifyModelError",
                "model_error_adjudicate_input",
                "classified_model_error",
                Effect::Pure,
                classify_model_error_step,
            ),
            Chip::new(
                "EvaluateRetryAndFailoverPolicy",
                "classified_model_error",
                "model_error_decision",
                Effect::Pure,
                evaluate_retry_and_failover_policy,
            ),
        ],
    )
}
