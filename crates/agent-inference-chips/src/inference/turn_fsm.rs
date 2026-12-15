//! Table-driven inference turn FSM, cold-policy retry/error classification, and adjudication chips.

use crate::table_util::{select, select_strict};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_BACKOFF_MS: u64 = 60_000;
pub const MAX_TRANSIENT_RETRIES: usize = 10;
pub const TRANSIENT_RETRIES_BEFORE_FAILOVER: usize = 3;
pub const MAX_EMPTY_RESPONSE_RETRIES: u8 = 5;
pub const MAX_AUTHORITY_NUDGES: u8 = 2;

pub const DEFAULT_EMPTY_RESPONSE_NUDGE: &str =
    "The previous response was empty (no text and no tool calls). Call a tool to make progress or invoke a valid completion tool.";
pub const DEFAULT_EXIT_CONTRACT_NUDGE: &str =
    "A plain-text response cannot terminate this turn. Continue executing tools or call a valid terminal tool.";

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

// ---------------------------------------------------------------------------
// Table-Driven Step Entry Router (folded from retired `step_entry_route_chip`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepEntryPlan {
    Abort,
    PrepareHttpAndCallModel,
    ExternalPrepareAndRun,
    ExternalRunPrepared,
}

#[derive(Debug, Clone, Copy)]
pub struct StepEntryRouteRule {
    pub aborted: Option<bool>,
    pub is_external: Option<bool>,
    pub external_prepared: Option<bool>,
    pub plan: StepEntryPlan,
}

pub const STEP_ENTRY_ROUTE_TABLE: &[StepEntryRouteRule] = &[
    StepEntryRouteRule {
        aborted: Some(true),
        is_external: None,
        external_prepared: None,
        plan: StepEntryPlan::Abort,
    },
    StepEntryRouteRule {
        aborted: Some(false),
        is_external: Some(false),
        external_prepared: None,
        plan: StepEntryPlan::PrepareHttpAndCallModel,
    },
    StepEntryRouteRule {
        aborted: Some(false),
        is_external: Some(true),
        external_prepared: Some(false),
        plan: StepEntryPlan::ExternalPrepareAndRun,
    },
    StepEntryRouteRule {
        aborted: Some(false),
        is_external: Some(true),
        external_prepared: Some(true),
        plan: StepEntryPlan::ExternalRunPrepared,
    },
];

/// Pure table-driven step entry router replacing the retired `step_entry_route_chip`.
pub fn route_step_entry(
    phase: TurnPhase,
    is_external: bool,
    external_prepared: bool,
    aborted: bool,
) -> Result<StepEntryPlan, String> {
    if matches!(
        phase,
        TurnPhase::Done | TurnPhase::Failed | TurnPhase::Aborted | TurnPhase::Unknown
    ) {
        return Err(format!("cannot enter step in terminal phase {phase:?}"));
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = select_strict(STEP_ENTRY_ROUTE_TABLE, |r| {
        m(r.aborted, aborted)
            && m(r.is_external, is_external)
            && m(r.external_prepared, external_prepared)
    })
    .map_err(|e| format!("STEP_ENTRY_ROUTE_TABLE: {e}"))?;
    Ok(rule.plan)
}

// ---------------------------------------------------------------------------
// 1. StepOutputAdjudicateChip: ClassifyModelOutput -> EvaluateExitAndRetryPolicy
// ---------------------------------------------------------------------------

/// Host-supplied exit contract policy evaluated when the model returns plain text without tool calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitContractPolicy {
    AllowPlainText,
    RequireContract {
        nudge_text: String,
        contract_tag: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawOutputKind {
    HasToolCalls,
    EmptyTryFailover,
    EmptyRetry,
    PlainText,
}

#[derive(Debug, Clone, Copy)]
pub struct EmptyRetryRule {
    pub attempt: usize,
    pub delay_secs: u64,
    pub append_nudge: bool,
}

pub const DEFAULT_EMPTY_RETRIES: &[EmptyRetryRule] = &[
    EmptyRetryRule {
        attempt: 0,
        delay_secs: 1,
        append_nudge: true,
    },
    EmptyRetryRule {
        attempt: 1,
        delay_secs: 2,
        append_nudge: false,
    },
    EmptyRetryRule {
        attempt: 2,
        delay_secs: 4,
        append_nudge: true,
    },
    EmptyRetryRule {
        attempt: 3,
        delay_secs: 6,
        append_nudge: false,
    },
    EmptyRetryRule {
        attempt: 4,
        delay_secs: 8,
        append_nudge: false,
    },
];

#[derive(Clone, Copy, Debug)]
pub struct OutputClassificationRule {
    pub matches: fn(&OutputAdjudicatePolicy, &StepOutputAdjudicateInput) -> bool,
    pub kind: RawOutputKind,
}

pub const DEFAULT_OUTPUT_CLASSIFICATION_RULES: &[OutputClassificationRule] = &[
    OutputClassificationRule {
        matches: |_, inp| inp.has_tool_calls,
        kind: RawOutputKind::HasToolCalls,
    },
    OutputClassificationRule {
        matches: |pol, inp| {
            !inp.has_tool_calls
                && !inp.has_text
                && inp.counters.empty_nudge_count >= pol.empty_failover_threshold
                && inp.allow_failover_switch
        },
        kind: RawOutputKind::EmptyTryFailover,
    },
    OutputClassificationRule {
        matches: |pol, inp| {
            !inp.has_tool_calls
                && !inp.has_text
                && !(inp.counters.empty_nudge_count >= pol.empty_failover_threshold
                    && inp.allow_failover_switch)
        },
        kind: RawOutputKind::EmptyRetry,
    },
    OutputClassificationRule {
        matches: |_, inp| !inp.has_tool_calls && inp.has_text,
        kind: RawOutputKind::PlainText,
    },
];

/// Cold read-only policy for `step_output_adjudicate_chip`.
#[derive(Clone, Copy, Debug)]
pub struct OutputAdjudicatePolicy {
    pub classification_rules: &'static [OutputClassificationRule],
    pub empty_retry_schedule: &'static [EmptyRetryRule],
    pub empty_failover_threshold: u8,
    pub max_authority_nudges: u8,
    pub default_empty_nudge: &'static str,
    pub default_exit_contract_nudge: &'static str,
}

pub const DEFAULT_OUTPUT_ADJUDICATE_POLICY: OutputAdjudicatePolicy = OutputAdjudicatePolicy {
    classification_rules: DEFAULT_OUTPUT_CLASSIFICATION_RULES,
    empty_retry_schedule: DEFAULT_EMPTY_RETRIES,
    empty_failover_threshold: 2,
    max_authority_nudges: MAX_AUTHORITY_NUDGES,
    default_empty_nudge: DEFAULT_EMPTY_RESPONSE_NUDGE,
    default_exit_contract_nudge: DEFAULT_EXIT_CONTRACT_NUDGE,
};

#[derive(Debug, Clone)]
pub struct StepOutputAdjudicateInput {
    pub counters: TurnCounters,
    pub has_tool_calls: bool,
    pub has_text: bool,
    pub allow_failover_switch: bool,
    pub exit_policy: ExitContractPolicy,
    pub empty_nudge_text: Option<String>,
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
        contract_tag: u8,
        nudge_text: String,
    },
    FailMissingExitContract {
        contract_tag: u8,
    },
    CompletePlainText,
}

fn classify_model_output(
    policy: &OutputAdjudicatePolicy,
    input: StepOutputAdjudicateInput,
) -> Result<ClassifiedModelOutput, String> {
    let kind = select_strict(policy.classification_rules, |r| (r.matches)(policy, &input))
        .map_err(|e| format!("output classification table: {e}"))?
        .kind;
    Ok(ClassifiedModelOutput { input, kind })
}

fn evaluate_exit_and_retry_policy(
    policy: &OutputAdjudicatePolicy,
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
                .unwrap_or_else(|| policy.default_empty_nudge.to_string());
            match select(policy.empty_retry_schedule, |r| {
                r.attempt == inp.counters.empty_nudge_count as usize
            }) {
                Some(rule) => Ok(StepOutputDecision::RetryEmptyResponse {
                    next_empty_count: inp.counters.empty_nudge_count + 1,
                    delay_secs: rule.delay_secs,
                    append_nudge: rule.append_nudge,
                    nudge_text,
                }),
                None => Ok(StepOutputDecision::FailTerminalEmptyResponse {
                    max_retries: policy.empty_retry_schedule.len() as u8,
                }),
            }
        }
        RawOutputKind::PlainText => match inp.exit_policy {
            ExitContractPolicy::AllowPlainText => Ok(StepOutputDecision::CompletePlainText),
            ExitContractPolicy::RequireContract {
                nudge_text,
                contract_tag,
            } => {
                if inp.counters.authority_nudge_count >= policy.max_authority_nudges {
                    Ok(StepOutputDecision::FailMissingExitContract { contract_tag })
                } else {
                    Ok(StepOutputDecision::NudgeExitContract {
                        next_authority_count: inp.counters.authority_nudge_count + 1,
                        contract_tag,
                        nudge_text: if nudge_text.trim().is_empty() {
                            policy.default_exit_contract_nudge.to_string()
                        } else {
                            nudge_text
                        },
                    })
                }
            }
        },
    }
}

/// Compile-time wired chip for adjudicating model outputs with injected cold `OutputAdjudicatePolicy`.
#[compile_chips(typed)]
pub fn step_output_adjudicate_chip(
) -> impl CompositeChip<OutputAdjudicatePolicy, StepOutputAdjudicateInput, StepOutputDecision> {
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
// 2. ModelErrorAdjudicateChip: ClassifyModelError -> EvaluateRetryAndFailoverPolicy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Aborted,
    Transient,
    RateLimit,
    Client4xx,
    NonRetryableConfig,
    ToolFailure,
}

#[derive(Clone, Copy, Debug)]
pub struct ErrorClassificationRule {
    pub matches: fn(&str, &str) -> bool,
    pub kind: ErrorKind,
}

pub const DEFAULT_ERROR_CLASSIFICATION_RULES: &[ErrorClassificationRule] = &[
    ErrorClassificationRule {
        matches: |c, _| c == "task.aborted" || c.contains("abort"),
        kind: ErrorKind::Aborted,
    },
    ErrorClassificationRule {
        matches: |c, m| {
            !(c == "task.aborted" || c.contains("abort"))
                && (c == "provider.429" || m.contains("rate limit") || m.contains("429"))
        },
        kind: ErrorKind::RateLimit,
    },
    ErrorClassificationRule {
        matches: |c, m| {
            !(c == "task.aborted" || c.contains("abort"))
                && !(c == "provider.429" || m.contains("rate limit") || m.contains("429"))
                && matches!(
                    c,
                    "provider.401"
                        | "provider.403"
                        | "provider.404"
                        | "context.budget"
                        | "provider.config"
                )
        },
        kind: ErrorKind::NonRetryableConfig,
    },
    ErrorClassificationRule {
        matches: |c, m| {
            !(c == "task.aborted" || c.contains("abort"))
                && !(c == "provider.429" || m.contains("rate limit") || m.contains("429"))
                && !matches!(
                    c,
                    "provider.401"
                        | "provider.403"
                        | "provider.404"
                        | "context.budget"
                        | "provider.config"
                )
                && c.starts_with("provider.4")
        },
        kind: ErrorKind::Client4xx,
    },
    ErrorClassificationRule {
        matches: |c, m| {
            !(c == "task.aborted" || c.contains("abort"))
                && !(c == "provider.429" || m.contains("rate limit") || m.contains("429"))
                && !c.starts_with("provider.4")
                && c != "context.budget"
                && c.starts_with("tool.")
        },
        kind: ErrorKind::ToolFailure,
    },
    ErrorClassificationRule {
        matches: |c, m| {
            !(c == "task.aborted" || c.contains("abort"))
                && !(c == "provider.429" || m.contains("rate limit") || m.contains("429"))
                && !matches!(
                    c,
                    "provider.401"
                        | "provider.403"
                        | "provider.404"
                        | "context.budget"
                        | "provider.config"
                )
                && !c.starts_with("provider.4")
                && !c.starts_with("tool.")
        },
        kind: ErrorKind::Transient,
    },
];

pub fn classify_error_kind_with_policy(
    rules: &[ErrorClassificationRule],
    code: &str,
    message: &str,
) -> ErrorKind {
    let c = code.trim().to_ascii_lowercase();
    let m = message.trim().to_ascii_lowercase();
    select(rules, |r| (r.matches)(&c, &m))
        .expect("mutually-exclusive error classification rules cover all errors")
        .kind
}

pub fn classify_error_kind(code: &str, message: &str) -> ErrorKind {
    classify_error_kind_with_policy(DEFAULT_ERROR_CLASSIFICATION_RULES, code, message)
}

#[derive(Debug, Clone, Copy)]
pub struct ErrorDecisionFacts {
    pub cancelled: bool,
    pub terminal_kind_or_exhausted: bool,
    pub switch_due: bool,
    pub effective_retryable: bool,
    pub has_backup: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum ErrorActionKind {
    Abort,
    FailTerminal,
    Failover,
    Retry,
}

#[derive(Clone, Copy, Debug)]
pub struct ErrorDecisionRule {
    pub aborted: Option<bool>,
    pub terminal: Option<bool>,
    pub switch_due: Option<bool>,
    pub retryable: Option<bool>,
    pub has_backup: Option<bool>,
    pub action: ErrorActionKind,
}

/// Complete mutually-exclusive decision partition evaluated via `appsdk_table_engine::find_rule`.
pub const DEFAULT_ERROR_DECISION_RULES: &[ErrorDecisionRule] = &[
    ErrorDecisionRule {
        aborted: Some(true),
        terminal: None,
        switch_due: None,
        retryable: None,
        has_backup: None,
        action: ErrorActionKind::Abort,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(true),
        switch_due: None,
        retryable: None,
        has_backup: None,
        action: ErrorActionKind::FailTerminal,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(false),
        switch_due: Some(true),
        retryable: None,
        has_backup: Some(true),
        action: ErrorActionKind::Failover,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(false),
        switch_due: Some(true),
        retryable: Some(true),
        has_backup: Some(false),
        action: ErrorActionKind::Retry,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(false),
        switch_due: Some(true),
        retryable: Some(false),
        has_backup: Some(false),
        action: ErrorActionKind::FailTerminal,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(false),
        switch_due: Some(false),
        retryable: Some(true),
        has_backup: None,
        action: ErrorActionKind::Retry,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(false),
        switch_due: Some(false),
        retryable: Some(false),
        has_backup: Some(true),
        action: ErrorActionKind::Failover,
    },
    ErrorDecisionRule {
        aborted: Some(false),
        terminal: Some(false),
        switch_due: Some(false),
        retryable: Some(false),
        has_backup: Some(false),
        action: ErrorActionKind::FailTerminal,
    },
];

/// Cold read-only policy for `model_error_adjudicate_chip`.
#[derive(Clone, Copy, Debug)]
pub struct ErrorAdjudicatePolicy {
    pub classification_rules: &'static [ErrorClassificationRule],
    pub decision_rules: &'static [ErrorDecisionRule],
    pub transient_retries_before_failover: usize,
    pub max_transient_retries: usize,
    pub client_4xx_retry_limit: usize,
    pub failover_delay_secs: u64,
    pub base_retry_delay_secs: u64,
    pub max_retry_delay_secs: u64,
}

pub const DEFAULT_ERROR_ADJUDICATE_POLICY: ErrorAdjudicatePolicy = ErrorAdjudicatePolicy {
    classification_rules: DEFAULT_ERROR_CLASSIFICATION_RULES,
    decision_rules: DEFAULT_ERROR_DECISION_RULES,
    transient_retries_before_failover: TRANSIENT_RETRIES_BEFORE_FAILOVER,
    max_transient_retries: MAX_TRANSIENT_RETRIES,
    client_4xx_retry_limit: TRANSIENT_RETRIES_BEFORE_FAILOVER,
    failover_delay_secs: 2,
    base_retry_delay_secs: 2,
    max_retry_delay_secs: 30,
};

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
    policy: &ErrorAdjudicatePolicy,
    input: ModelErrorAdjudicateInput,
) -> Result<ClassifiedModelError, String> {
    let kind = classify_error_kind_with_policy(
        policy.classification_rules,
        &input.error_code,
        &input.error_message,
    );
    Ok(ClassifiedModelError { input, kind })
}

fn evaluate_retry_and_failover_policy(
    policy: &ErrorAdjudicatePolicy,
    classified: ClassifiedModelError,
) -> Result<ModelErrorDecision, String> {
    let inp = &classified.input;
    let switch_threshold = if inp.counters.used_failover {
        policy.max_transient_retries
    } else {
        policy.transient_retries_before_failover
    };
    let client_4xx_retryable = inp.allow_client_4xx_retry
        && classified.kind == ErrorKind::Client4xx
        && inp.counters.step_retries < policy.client_4xx_retry_limit;
    let facts = ErrorDecisionFacts {
        cancelled: inp.cancelled || classified.kind == ErrorKind::Aborted,
        terminal_kind_or_exhausted: inp.counters.retry_budget.exhausted()
            || matches!(
                classified.kind,
                ErrorKind::NonRetryableConfig | ErrorKind::ToolFailure
            ),
        switch_due: inp.counters.step_retries >= switch_threshold,
        effective_retryable: inp.retryable || client_4xx_retryable,
        has_backup: inp.has_backup_provider,
    };
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = select_strict(policy.decision_rules, |r| {
        m(r.aborted, facts.cancelled)
            && m(r.terminal, facts.terminal_kind_or_exhausted)
            && m(r.switch_due, facts.switch_due)
            && m(r.retryable, facts.effective_retryable)
            && m(r.has_backup, facts.has_backup)
    })
    .map_err(|e| format!("error decision table: {e}"))?;

    Ok(match rule.action {
        ErrorActionKind::Abort => ModelErrorDecision::Abort,
        ErrorActionKind::FailTerminal => ModelErrorDecision::FailTerminal,
        ErrorActionKind::Failover => ModelErrorDecision::Failover {
            delay_secs: policy.failover_delay_secs,
        },
        ErrorActionKind::Retry => {
            let shift = (inp.counters.retry_budget.used as u32).min(4);
            let delay_secs = (policy.base_retry_delay_secs.saturating_mul(1u64 << shift))
                .min(policy.max_retry_delay_secs);
            ModelErrorDecision::Retry { delay_secs }
        }
    })
}

/// Compile-time wired chip for model error classification, backoff retry, and backup provider failover.
#[compile_chips(typed)]
pub fn model_error_adjudicate_chip(
) -> impl CompositeChip<ErrorAdjudicatePolicy, ModelErrorAdjudicateInput, ModelErrorDecision> {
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
