//! Pure Finite-State-Machine (FSM) Operator for the Live Model Inference Turn Loop.
//!
//! Strictly separates:
//! 1. `enabled_turn_operations(state)` — which runtime step operations are legal in each turn phase
//! 2. `evaluate_turn_model_output(counters, ctx)` — pure deterministic step transition after a model response
//! 3. `TurnStepCounters::error_decision` — submission retry budget and per-step provider selection
//! 4. Pure safety circuit breakers (`check_anti_spin_breaker`, `detect_runaway_tool_spin`)
//!
//! Zero IO, zero async, zero KV-cache mutations. Preserves append-only messages and fixed per-turn tool prefix.

use super::error_fsm_op::{classify_error_kind, ErrorKind};
use super::object_coupling_table::{OutputContract, OutputEffect, OutputFacts};
use super::table_engine::{table_enabled_operations, TransitionRule};
use super::EnabledOp;
use crate::table_rows::{ordered, select};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const ANTI_SPIN_WINDOW_MS: i64 = 120_000;
pub const ANTI_SPIN_MAX_STARTS: usize = 6;
pub use agent_inference_chips::inference::{MAX_AUTHORITY_NUDGES, MAX_EMPTY_RESPONSE_RETRIES};

pub(crate) fn phase_to_chip(phase: TurnLoopState) -> agent_inference_chips::inference::TurnPhase {
    use agent_inference_chips::inference::TurnPhase;
    match phase {
        TurnLoopState::Preparing => TurnPhase::Preparing,
        TurnLoopState::CallingModel => TurnPhase::CallingModel,
        TurnLoopState::ExecutingTools => TurnPhase::ExecutingTools,
        TurnLoopState::RecoveringEmptyResponse => TurnPhase::RecoveringEmptyResponse,
        TurnLoopState::NudgingExitContract => TurnPhase::NudgingExitContract,
        TurnLoopState::FailingOver => TurnPhase::FailingOver,
        TurnLoopState::Finalizing => TurnPhase::Finalizing,
        TurnLoopState::Done => TurnPhase::Done,
        TurnLoopState::Failed => TurnPhase::Failed,
        TurnLoopState::Aborted => TurnPhase::Aborted,
        TurnLoopState::Unknown => TurnPhase::Unknown,
    }
}

fn phase_from_chip(phase: agent_inference_chips::inference::TurnPhase) -> TurnLoopState {
    use agent_inference_chips::inference::TurnPhase;
    match phase {
        TurnPhase::Preparing => TurnLoopState::Preparing,
        TurnPhase::CallingModel => TurnLoopState::CallingModel,
        TurnPhase::ExecutingTools => TurnLoopState::ExecutingTools,
        TurnPhase::RecoveringEmptyResponse => TurnLoopState::RecoveringEmptyResponse,
        TurnPhase::NudgingExitContract => TurnLoopState::NudgingExitContract,
        TurnPhase::FailingOver => TurnLoopState::FailingOver,
        TurnPhase::Finalizing => TurnLoopState::Finalizing,
        TurnPhase::Done => TurnLoopState::Done,
        TurnPhase::Failed => TurnLoopState::Failed,
        TurnPhase::Aborted => TurnLoopState::Aborted,
        TurnPhase::Unknown => TurnLoopState::Unknown,
    }
}

fn op_to_chip(op: TurnOp) -> agent_inference_chips::inference::TurnOp {
    use agent_inference_chips::inference::TurnOp as ChipOp;
    match op {
        TurnOp::Empty => ChipOp::Empty,
        TurnOp::SwitchEmpty => ChipOp::SwitchEmpty,
        TurnOp::Retry => ChipOp::Retry,
        TurnOp::Finish => ChipOp::Finish,
        TurnOp::Abort => ChipOp::Abort,
        TurnOp::Fail => ChipOp::Fail,
        TurnOp::CompactContext => ChipOp::CompactContext,
        TurnOp::RotateCheckpoint => ChipOp::RotateCheckpoint,
        TurnOp::CallModel => ChipOp::CallModel,
        TurnOp::ExecuteTools => ChipOp::ExecuteTools,
        TurnOp::Nudge => ChipOp::Nudge,
        TurnOp::Failover => ChipOp::Failover,
        TurnOp::Finalize => ChipOp::Finalize,
    }
}

fn counters_to_chip(c: &TurnStepCounters) -> agent_inference_chips::inference::TurnCounters {
    agent_inference_chips::inference::TurnCounters {
        phase: phase_to_chip(c.phase),
        retry_budget: c.retry_budget,
        step_retries: c.step_retries,
        step_index: c.step_index,
        empty_nudge_count: c.empty_nudge_count,
        authority_nudge_count: c.authority_nudge_count,
        used_failover: c.used_failover,
        tried_provider_count: c.tried_provider_count,
    }
}

fn error_kind_to_probe_code(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Aborted => "task.aborted",
        ErrorKind::RateLimited => "provider.429",
        ErrorKind::NonRetryableConfig => "provider.config",
        ErrorKind::ToolFailure => "tool.failed",
        ErrorKind::Client4xx => "provider.400",
        ErrorKind::StreamDecode
        | ErrorKind::StreamIdleTimeout
        | ErrorKind::HeaderTimeout
        | ErrorKind::Network
        | ErrorKind::Upstream5xx
        | ErrorKind::Unknown => "provider.500",
    }
}

pub const EMPTY_RESPONSE_NUDGE_TEXT: &str = "你上一轮返回了空响应（无正文且无工具调用），严禁在未完成目标时静默停止。请立即继续调用工具完成本轮任务，或调用 turn.end / task.close / ask.user 合法收口。";
pub const NON_EXPLICIT_EXIT_NUDGE_TEXT: &str = "严禁静默停机或原地等待：非显式 Agent / Sub-Agent 遇到任何情况只能「往下传」或「往上传」，不能纯文本停下来！请立即调用合同工具：1) 继续拆派子单用 task.create；2) 已完成用 turn.end(outcome=\"succeeded\", summary=\"<必填结果与证据>\") 交还派发者；3) 遇阻塞/需补充信息用 ask.agent(question=\"<阻塞原因与需补充信息>\") 或 permission.request(reason=\"<阻塞原因>\") 向上游派发者提交问题报告。";
pub const EXPLICIT_EXIT_NUDGE_TEXT: &str = "执行权守恒约束：当前任务尚未关闭且没有任何在途子任务或接收方，执行权仍在你手中，你不能仅靠纯文本停下来。请立即选择合法出口之一：1) 调用 task.create / task.handoff 移交执行权；2) 若需用户确认/验收/授权，调用 ask.user(question, options=[...]) 移交执行权给用户；3) 若已完全收口无需确认，调用 task.close 正式关闭任务。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnLoopState {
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
    /// Fail-closed fallback state for any unrecognized or corrupted runtime phase.
    Unknown,
}

/// Canonical alias to unified `ErrorFSM`'s `ErrorKind` (single source of truth).
pub type TurnErrorKind = ErrorKind;

/// Delegates directly to unified `ErrorFSM::classify_error_kind` (zero duplicate logic).
pub fn classify_turn_error_kind(code: &str, _message: &str) -> TurnErrorKind {
    classify_error_kind(code, "")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TurnStepCounters {
    pub phase: TurnLoopState,
    pub retry_budget: crate::retry_op::RetryBudget,
    pub step_retries: usize,
    pub step_index: usize,
    pub empty_nudge_count: u8,
    pub authority_nudge_count: u8,
    pub used_failover: bool,
    pub tried_provider_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnModelOutputContext {
    pub output_facts: OutputFacts,
    pub has_tool_calls: bool,
    pub has_text: bool,
    pub is_ceo_emergency_pool: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnStepDecision {
    /// Repeated empty responses on primary (or CEO emergency pool) -> attempt backup failover first.
    TryFailoverOnEmptyResponse,
    /// Backoff retry for transient empty response; optionally appends a reminder user message.
    RetryEmptyResponse {
        next_empty_count: u8,
        delay_secs: u64,
        append_nudge: bool,
        nudge_text: &'static str,
    },
    /// Exhausted empty-response retries -> explicit terminal failure (never fake success).
    FailTerminalEmptyResponse { max_retries: u8 },
    /// Model emitted tool calls -> execute tool batch (preserving exact `call_id` order).
    ExecuteToolCalls,
    /// Model emitted plain text without legal exit contract -> remind and continue loop.
    NudgeExitContract {
        next_authority_count: u8,
        for_non_explicit: bool,
        nudge_text: &'static str,
    },
    /// Exhausted exit-contract nudges -> explicit `missing_exit_contract` failure (never synthetic approval).
    FailMissingExitContract { for_non_explicit: bool },
    /// Legal plain-text completion (Design panelist, already-closed task, or active delegation/timer holder).
    CompletePlainText(OutputEffect),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnErrorDecision {
    Retry,
    Abort,
    Failover { delay_secs: u64 },
    FailTerminal,
}

pub(crate) const ALL_TURN_OPS: &[TurnOp] = &[
    TurnOp::Empty,
    TurnOp::SwitchEmpty,
    TurnOp::Retry,
    TurnOp::Finish,
    TurnOp::Abort,
    TurnOp::Fail,
    TurnOp::CompactContext,
    TurnOp::RotateCheckpoint,
    TurnOp::CallModel,
    TurnOp::ExecuteTools,
    TurnOp::Nudge,
    TurnOp::Failover,
    TurnOp::Finalize,
];

impl Default for TurnLoopState {
    fn default() -> Self { Self::Preparing }
}

// @table:transitions object=TurnLoop module=turn-loop initial=Preparing,Unknown terminal=Done,Failed,Aborted
pub(crate) const TURN_TRANSITIONS: &[TransitionRule<TurnLoopState, TurnOp>] = &[
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::ExecuteTools, TurnLoopState::ExecutingTools),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Empty, TurnLoopState::RecoveringEmptyResponse),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::SwitchEmpty, TurnLoopState::FailingOver),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Failover, TurnLoopState::FailingOver),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Retry, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Nudge, TurnLoopState::NudgingExitContract),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Finish, TurnLoopState::Finalizing),
    TransitionRule::new(TurnLoopState::ExecutingTools, TurnOp::Finish, TurnLoopState::Finalizing),
    TransitionRule::new(TurnLoopState::Preparing, TurnOp::Fail, TurnLoopState::Failed),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Fail, TurnLoopState::Failed),
    TransitionRule::new(TurnLoopState::FailingOver, TurnOp::Fail, TurnLoopState::Failed),
    TransitionRule::new(TurnLoopState::RecoveringEmptyResponse, TurnOp::Fail, TurnLoopState::Failed),
    TransitionRule::new(TurnLoopState::NudgingExitContract, TurnOp::Fail, TurnLoopState::Failed),
    TransitionRule::new(TurnLoopState::Preparing, TurnOp::Abort, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Abort, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::ExecutingTools, TurnOp::Abort, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::FailingOver, TurnOp::Abort, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::RecoveringEmptyResponse, TurnOp::Abort, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::NudgingExitContract, TurnOp::Abort, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::RecoveringEmptyResponse, TurnOp::CompactContext, TurnLoopState::RecoveringEmptyResponse),
    TransitionRule::new(TurnLoopState::NudgingExitContract, TurnOp::CompactContext, TurnLoopState::NudgingExitContract),
    TransitionRule::new(TurnLoopState::FailingOver, TurnOp::CompactContext, TurnLoopState::FailingOver),
    TransitionRule::new(TurnLoopState::Preparing, TurnOp::CompactContext, TurnLoopState::Preparing),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::CompactContext, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::Preparing, TurnOp::CallModel, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::CallModel, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::RecoveringEmptyResponse, TurnOp::CallModel, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::NudgingExitContract, TurnOp::CallModel, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::FailingOver, TurnOp::CallModel, TurnLoopState::CallingModel),
    TransitionRule::new(TurnLoopState::CallingModel, TurnOp::RotateCheckpoint, TurnLoopState::Preparing),
    TransitionRule::new(TurnLoopState::ExecutingTools, TurnOp::ExecuteTools, TurnLoopState::Preparing),
    TransitionRule::new(TurnLoopState::Finalizing, TurnOp::Finalize, TurnLoopState::Done),
    TransitionRule::new(TurnLoopState::Done, TurnOp::Finalize, TurnLoopState::Done),
    TransitionRule::new(TurnLoopState::Failed, TurnOp::Finalize, TurnLoopState::Failed),
    TransitionRule::new(TurnLoopState::Aborted, TurnOp::Finalize, TurnLoopState::Aborted),
    TransitionRule::new(TurnLoopState::Unknown, TurnOp::Finalize, TurnLoopState::Failed),
];

fn turn_deny_reason(_state: TurnLoopState, op: TurnOp) -> &'static str {
    match op {
        TurnOp::Empty | TurnOp::SwitchEmpty | TurnOp::Retry => "当前阶段不允许重试模型请求",
        TurnOp::Finish | TurnOp::Abort | TurnOp::Fail => "当前阶段不允许此结束操作",
        TurnOp::CompactContext => "仅在准备或调用模型前允许压缩上下文",
        TurnOp::RotateCheckpoint => "仅在模型输出阶段摘要后允许轮转写入 Checkpoint",
        TurnOp::CallModel => "当前轮次阶段不允许发起模型请求",
        TurnOp::ExecuteTools => "仅在模型返回工具调用后进入工具执行阶段",
        TurnOp::Nudge => "仅在空响应或缺失收口合同时允许追加提醒",
        TurnOp::Failover => "仅在失败或连续空响应阶段允许主备切换",
        TurnOp::Finalize => "仅在轮次终止收口或 Unknown 保护态允许执行 Finalize",
    }
}

/// Pure table-driven per-state operation enablement query for the Turn Loop FSM.
pub fn enabled_turn_operations(state: TurnLoopState) -> Vec<EnabledOp<TurnOp>> {
    table_enabled_operations(state, ALL_TURN_OPS, TURN_TRANSITIONS, turn_deny_reason)
}

/// Retry ordinal at which to consult the configured backup chain.
pub fn compute_transient_retry_limit(used_failover: bool) -> usize {
    if used_failover {
        agent_inference_chips::inference::MAX_TRANSIENT_RETRIES
    } else {
        agent_inference_chips::inference::TRANSIENT_RETRIES_BEFORE_FAILOVER
    }
}

pub fn evaluate_empty_response_retry(counters: &TurnStepCounters) -> TurnStepDecision {
    use agent_inference_chips::inference::{
        step_output_adjudicate_chip, ExitContractPolicy, StepOutputAdjudicateInput,
        StepOutputDecision,
    };
    use pipeline_runtime::ontology::CompositeChip;

    let mut chip_counters = counters_to_chip(counters);
    // Bypass failover check when explicitly asking for empty-response retry only.
    chip_counters.used_failover = true;
    match step_output_adjudicate_chip()
        .run(
            &crate::inference_bridge::HA_OUTPUT_ADJUDICATE_POLICY,
            StepOutputAdjudicateInput {
                counters: chip_counters,
                has_tool_calls: false,
                has_text: false,
                allow_failover_switch: false,
                exit_policy: ExitContractPolicy::AllowPlainText,
                empty_nudge_text: Some(EMPTY_RESPONSE_NUDGE_TEXT.to_string()),
            },
        )
        .expect("empty retry adjudication covers all counts")
    {
        StepOutputDecision::RetryEmptyResponse {
            next_empty_count,
            delay_secs,
            append_nudge,
            ..
        } => TurnStepDecision::RetryEmptyResponse {
            next_empty_count,
            delay_secs,
            append_nudge,
            nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
        },
        StepOutputDecision::FailTerminalEmptyResponse { max_retries } => {
            TurnStepDecision::FailTerminalEmptyResponse { max_retries }
        }
        other => unreachable!("unexpected empty retry chip decision: {other:?}"),
    }
}

pub fn evaluate_turn_model_output(
    counters: &TurnStepCounters,
    ctx: &TurnModelOutputContext,
) -> TurnStepDecision {
    use agent_inference_chips::inference::{
        step_output_adjudicate_chip, ExitContractPolicy, StepOutputAdjudicateInput,
        StepOutputDecision,
    };
    use pipeline_runtime::ontology::CompositeChip;

    let resolved_exit = if !ctx.has_tool_calls && ctx.has_text {
        Some(ctx.output_facts.resolve(OutputContract::PlainText))
    } else {
        None
    };
    let (exit_policy, complete_effect) = match resolved_exit {
        Some(OutputEffect::RequireExit { worker }) => (
            ExitContractPolicy::RequireContract {
                nudge_text: if worker {
                    NON_EXPLICIT_EXIT_NUDGE_TEXT.to_string()
                } else {
                    EXPLICIT_EXIT_NUDGE_TEXT.to_string()
                },
                contract_tag: u8::from(worker),
            },
            None,
        ),
        Some(effect) => (ExitContractPolicy::AllowPlainText, Some(effect)),
        None => (ExitContractPolicy::AllowPlainText, None),
    };
    let allow_failover_switch = !ctx.output_facts.is_design_agent
        && (!counters.used_failover
            || (ctx.is_ceo_emergency_pool && counters.tried_provider_count < 16));

    let decision = step_output_adjudicate_chip()
        .run(
            &crate::inference_bridge::HA_OUTPUT_ADJUDICATE_POLICY,
            StepOutputAdjudicateInput {
                counters: counters_to_chip(counters),
                has_tool_calls: ctx.has_tool_calls,
                has_text: ctx.has_text,
                allow_failover_switch,
                exit_policy,
                empty_nudge_text: Some(EMPTY_RESPONSE_NUDGE_TEXT.to_string()),
            },
        )
        .expect("step output adjudication covers every output state");

    match decision {
        StepOutputDecision::ExecuteToolCalls => TurnStepDecision::ExecuteToolCalls,
        StepOutputDecision::TryFailoverOnEmptyResponse => {
            TurnStepDecision::TryFailoverOnEmptyResponse
        }
        StepOutputDecision::RetryEmptyResponse {
            next_empty_count,
            delay_secs,
            append_nudge,
            ..
        } => TurnStepDecision::RetryEmptyResponse {
            next_empty_count,
            delay_secs,
            append_nudge,
            nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
        },
        StepOutputDecision::FailTerminalEmptyResponse { max_retries } => {
            TurnStepDecision::FailTerminalEmptyResponse { max_retries }
        }
        StepOutputDecision::NudgeExitContract {
            next_authority_count,
            contract_tag,
            ..
        } => {
            let for_worker = contract_tag != 0;
            TurnStepDecision::NudgeExitContract {
                next_authority_count,
                for_non_explicit: for_worker,
                nudge_text: if for_worker {
                    NON_EXPLICIT_EXIT_NUDGE_TEXT
                } else {
                    EXPLICIT_EXIT_NUDGE_TEXT
                },
            }
        }
        StepOutputDecision::FailMissingExitContract { contract_tag } => {
            TurnStepDecision::FailMissingExitContract {
                for_non_explicit: contract_tag != 0,
            }
        }
        StepOutputDecision::CompletePlainText => TurnStepDecision::CompletePlainText(
            complete_effect.expect("plain text completion carries resolved OutputEffect"),
        ),
    }
}

impl TurnStepDecision {
    /// None means the lookup produced no candidate. Some(true) means
    /// endpoint resolution returned an identity already tried this step.
    pub fn empty_lookup_result(counters: &TurnStepCounters, already_tried: Option<bool>) -> Self {
        const LOOKUP: &[(Option<bool>, fn(&TurnStepCounters) -> TurnStepDecision)] = &[
            (None, evaluate_empty_response_retry),
            (Some(true), evaluate_empty_response_retry),
            (Some(false), |_| TurnStepDecision::TryFailoverOnEmptyResponse),
        ];
        let (_, effect) = select(LOOKUP, |r| r.0 == already_tried).expect("backup lookup result");
        effect(counters)
    }

    pub fn operation(&self) -> TurnOp {
        use TurnStepDecision::*;
        match self {
            TryFailoverOnEmptyResponse => TurnOp::SwitchEmpty,
            RetryEmptyResponse { .. } => TurnOp::Empty,
            ExecuteToolCalls => TurnOp::ExecuteTools,
            NudgeExitContract { .. } => TurnOp::Nudge,
            FailTerminalEmptyResponse { .. } | FailMissingExitContract { .. } => TurnOp::Fail,
            CompletePlainText(_) => TurnOp::Finish,
        }
    }
}

/// A lookup has no effects on retry counters. Only its actual result admits a switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnErrorPlan {
    Ready(TurnErrorDecision),
    Lookup { missing: TurnErrorDecision },
}

impl TurnErrorPlan {
    pub fn needs_backup(self) -> bool {
        matches!(self, Self::Lookup { .. })
    }

    pub fn resolve(self, available: bool, cancelled: bool) -> TurnErrorDecision {
        use TurnErrorDecision::*;
        let original = match self {
            Self::Ready(d) | Self::Lookup { missing: d } => d,
        };
        let outcomes = [
            (cancelled, Abort),
            (self.needs_backup() && available, Failover { delay_secs: 2 }),
            (true, original),
        ];
        ordered(&outcomes, |r| r.0).expect("provider lookup outcome").1
    }
}

pub fn evaluate_turn_error_transition(kind: TurnErrorKind, has_fallback: bool) -> TurnErrorDecision {
    TurnStepCounters::default().error_decision(kind, false, false, has_fallback)
}

impl TurnStepCounters {
    pub fn request_index(&self) -> usize {
        self.step_index + usize::from(matches!(self.phase, TurnLoopState::Preparing | TurnLoopState::NudgingExitContract))
    }

    pub fn error_decision(&self, kind: ErrorKind, retryable: bool, design: bool, backup: bool) -> TurnErrorDecision {
        self.error_plan(kind, retryable, design, false).resolve(backup, false)
    }

    pub fn error_plan(&self, kind: ErrorKind, retryable: bool, design: bool, cancelled: bool) -> TurnErrorPlan {
        use agent_inference_chips::inference::{
            model_error_adjudicate_chip, ModelErrorAdjudicateInput, ModelErrorDecision,
        };
        use pipeline_runtime::ontology::CompositeChip;
        use TurnErrorDecision as D;

        let map_decision = |dec: ModelErrorDecision| -> D {
            match dec {
                ModelErrorDecision::Abort => D::Abort,
                ModelErrorDecision::Retry { .. } => D::Retry,
                ModelErrorDecision::Failover { delay_secs } => D::Failover { delay_secs },
                ModelErrorDecision::FailTerminal => D::FailTerminal,
            }
        };
        let error_code = error_kind_to_probe_code(kind);
        let without_backup = model_error_adjudicate_chip()
            .run(
                &crate::inference_bridge::HA_ERROR_ADJUDICATE_POLICY,
                ModelErrorAdjudicateInput {
                    counters: counters_to_chip(self),
                    error_code: error_code.into(),
                    error_message: String::new(),
                    retryable,
                    has_backup_provider: false,
                    cancelled,
                    allow_client_4xx_retry: design,
                },
            )
            .expect("model error adjudication without backup covers all error kinds");
        if design {
            return TurnErrorPlan::Ready(map_decision(without_backup));
        }
        let with_backup = model_error_adjudicate_chip()
            .run(
                &crate::inference_bridge::HA_ERROR_ADJUDICATE_POLICY,
                ModelErrorAdjudicateInput {
                    counters: counters_to_chip(self),
                    error_code: error_code.into(),
                    error_message: String::new(),
                    retryable,
                    has_backup_provider: true,
                    cancelled,
                    allow_client_4xx_retry: false,
                },
            )
            .expect("model error adjudication with backup covers all error kinds");
        match with_backup {
            ModelErrorDecision::Failover { .. } => {
                TurnErrorPlan::Lookup {
                    missing: map_decision(without_backup),
                }
            }
            other => TurnErrorPlan::Ready(map_decision(other)),
        }
    }

    pub fn transition(&mut self, op: TurnOp) -> Result<(), String> {
        let mut chip = counters_to_chip(self);
        let chip_op = op_to_chip(op);
        if let Err(err) = chip.transition(chip_op) {
            if err.contains("exhausted") {
                return Err("本次提交的暂态重试额度已用完".to_string());
            }
            return Err(format!("{} ({err})", turn_deny_reason(self.phase, op)));
        }
        self.phase = phase_from_chip(chip.phase);
        self.retry_budget = chip.retry_budget;
        self.step_retries = chip.step_retries;
        self.step_index = chip.step_index;
        self.empty_nudge_count = chip.empty_nudge_count;
        self.authority_nudge_count = chip.authority_nudge_count;
        self.used_failover = chip.used_failover;
        Ok(())
    }

    pub fn after_output(&mut self, ended: bool, aborted: bool) -> Result<(), String> {
        use TurnLoopState::*;
        // A missing row is illegal. None means the output action already
        // committed the complete transition, including any terminal state.
        const AFTER: &[(TurnLoopState, bool, bool, Option<TurnOp>)] = &[
            (ExecutingTools, false, false, Some(TurnOp::ExecuteTools)),
            (ExecutingTools, true, false, Some(TurnOp::Finish)),
            (ExecutingTools, false, true, Some(TurnOp::Abort)),
            (ExecutingTools, true, true, Some(TurnOp::Abort)),
            (RecoveringEmptyResponse, false, false, None),
            (RecoveringEmptyResponse, true, false, Some(TurnOp::Abort)),
            (RecoveringEmptyResponse, false, true, Some(TurnOp::Abort)),
            (RecoveringEmptyResponse, true, true, Some(TurnOp::Abort)),
            (NudgingExitContract, false, false, None),
            (NudgingExitContract, false, true, Some(TurnOp::Abort)),
            (NudgingExitContract, true, true, Some(TurnOp::Abort)),
            (Finalizing, true, false, None),
            (Finalizing, true, true, None),
            (Failed, true, false, None),
            (Failed, true, true, None),
        ];
        let op = select(AFTER, |&(s, e, a, _)| (s, e, a) == (self.phase, ended, aborted))
            .ok_or_else(|| format!("无效模型输出状态 {:?}", self.phase))?.3;
        op.map_or(Ok(()), |op| self.transition(op))
    }
}
/// Pure framework-level anti-spin circuit breaker: trips if the same task starts >= `max_starts`
/// times within `window_ms`.
pub fn check_anti_spin_breaker(
    timestamps: &mut VecDeque<i64>,
    now_ms: i64,
    window_ms: i64,
    max_starts: usize,
    has_new_facts: bool,
) -> Option<usize> {
    if has_new_facts {
        timestamps.clear();
        timestamps.push_back(now_ms);
        return None;
    }
    let cutoff = now_ms.saturating_sub(window_ms);
    while timestamps.front().copied().is_some_and(|ts| ts < cutoff) {
        timestamps.pop_front();
    }
    timestamps.push_back(now_ms);
    if timestamps.len() >= max_starts {
        Some(timestamps.len())
    } else {
        None
    }
}

/// One completed call. Display text, provider call IDs and error prose are not work identity.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecution {
    operation: &'static str,
    target: std::collections::BTreeMap<String, serde_json::Value>,
    ok: bool,
}

impl ToolExecution {
    pub fn participates(name: &str) -> bool {
        ha_config::lookup_op_contract(name)
            .is_some_and(|row| ordered(SPIN_PAIRS, |pair| pair.0 == row.name).is_some())
    }

    pub fn from_call(call: &ha_types::ToolCall, ok: bool) -> Option<Self> {
        let operation = ha_config::lookup_op_contract(&call.name)?.name;
        let target = if Self::participates(operation) {
            call.arguments.iter()
                .filter(|(key, _)| !matches!(key.as_str(), "purpose" | "summary"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        } else {
            Default::default()
        };
        Some(Self { operation, target, ok })
    }

    pub fn record(window: &mut Vec<Self>, event: Option<Self>) {
        if let Some(event) = event.filter(|e| Self::participates(e.operation)) {
            if window.len() == SPIN_WINDOW {
                window.remove(0);
            }
            window.push(event);
        } else {
            window.clear();
        }
    }
}

const SPIN_PAIRS: &[(&str, &str)] = &[
    ("swarm.spawn", "task.close"),
    ("task.close", "swarm.spawn"),
];
const SPIN_WINDOW: usize = 6;

/// Three identical cycles (including outcomes) in either direction, within one turn.
pub fn detect_runaway_tool_spin(events: &[ToolExecution]) -> Option<String> {
    let tail = events.get(events.len().checked_sub(SPIN_WINDOW)?..)?;
    let pair = (tail[0].operation, tail[1].operation);
    (select(SPIN_PAIRS, |p| *p == pair).is_some() && tail.chunks_exact(2).all(|chunk| chunk == &tail[..2]))
        .then(|| "检测到单轮内连续 3 轮 task.create ↔ task.close 空转死循环，框架已触发熔断并终止本轮执行，防止无限消耗 token。".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::object_coupling_table::{BackendAutoCloseFacts, OutputDisposition};
    use ha_types::ConsoleAgentRole;

    fn base_ctx() -> TurnModelOutputContext {
        TurnModelOutputContext {
            output_facts: OutputFacts {
                disposition: OutputDisposition::CheckAuthority,
                authority: BackendAutoCloseFacts {
                    role: ConsoleAgentRole::Explicit, has_parent_task: false,
                },
                is_design_agent: false, shared: false, has_agent_creator: false,
                has_pending_timer: false,
            },
            has_tool_calls: false,
            has_text: false,
            is_ceo_emergency_pool: false,
        }
    }

    #[test]
    fn turn_fsm_handles_unknown_state_and_error_classification_fail_closed() {
        let unknown_ops = enabled_turn_operations(TurnLoopState::Unknown);
        assert!(unknown_ops.iter().any(|o| o.op == TurnOp::Finalize && o.enabled));
        assert!(unknown_ops.iter().any(|o| o.op == TurnOp::CallModel && !o.enabled));
        assert!(unknown_ops.iter().any(|o| o.op == TurnOp::ExecuteTools && !o.enabled));

        assert_eq!(
            classify_turn_error_kind("provider.stream_error", "Responses SSE stream read error: error decoding response body"),
            TurnErrorKind::StreamDecode
        );
        assert_eq!(
            classify_turn_error_kind("provider.header_timeout", "Responses HTTP header timeout after 120000ms"),
            TurnErrorKind::HeaderTimeout
        );
        assert_eq!(
            classify_turn_error_kind("totally.new.code", "some unexpected error"),
            TurnErrorKind::Unknown
        );
        assert_eq!(
            evaluate_turn_error_transition(TurnErrorKind::Unknown, true),
            TurnErrorDecision::Failover { delay_secs: 2 }
        );
        assert_eq!(
            evaluate_turn_error_transition(TurnErrorKind::Unknown, false),
            TurnErrorDecision::FailTerminal
        );
    }

    #[test]
    fn turn_fsm_rejects_ambiguous_transition_rules() {
        let duplicated = [
            TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Retry, TurnLoopState::CallingModel),
            TransitionRule::new(TurnLoopState::CallingModel, TurnOp::Retry, TurnLoopState::FailingOver),
        ];
        assert!(super::super::table_engine::table_evaluate_transition(
            TurnLoopState::CallingModel,
            TurnOp::Retry,
            &duplicated,
            turn_deny_reason,
        )
        .is_err());
    }

    #[test]
    fn turn_error_decisions_match_retry_and_terminal_policy() {
        use TurnErrorDecision::{Abort, FailTerminal, Failover};
        let cases = [
            (TurnErrorKind::Aborted, Abort),
            (TurnErrorKind::StreamDecode, Failover { delay_secs: 2 }),
            (TurnErrorKind::StreamIdleTimeout, Failover { delay_secs: 2 }),
            (TurnErrorKind::HeaderTimeout, Failover { delay_secs: 2 }),
            (TurnErrorKind::RateLimited, Failover { delay_secs: 2 }),
            (TurnErrorKind::Network, Failover { delay_secs: 2 }),
            (TurnErrorKind::Upstream5xx, Failover { delay_secs: 2 }),
            (TurnErrorKind::Client4xx, Failover { delay_secs: 2 }),
            (TurnErrorKind::NonRetryableConfig, FailTerminal),
            (TurnErrorKind::ToolFailure, FailTerminal),
            (TurnErrorKind::Unknown, Failover { delay_secs: 2 }),
        ];
        for (kind, with_fallback) in cases {
            assert_eq!(evaluate_turn_error_transition(kind, true), with_fallback, "{kind:?} with fallback");
            assert_eq!(evaluate_turn_error_transition(kind, false), if with_fallback == Abort || with_fallback == FailTerminal { with_fallback } else { FailTerminal }, "{kind:?} without fallback");
        }
    }

    #[test]
    fn turn_fsm_handles_empty_response_retry_failover_and_terminal_failure() {
        let ctx = base_ctx();
        let mut c = TurnStepCounters::default();

        // Attempt 1: retry with 1s delay + nudge
        assert_eq!(
            evaluate_turn_model_output(&c, &ctx),
            TurnStepDecision::RetryEmptyResponse {
                next_empty_count: 1,
                delay_secs: 1,
                append_nudge: true,
                nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
            }
        );

        // Attempt 3 (>=2 on primary): triggers failover attempt first
        c.empty_nudge_count = 2;
        assert_eq!(
            evaluate_turn_model_output(&c, &ctx),
            TurnStepDecision::TryFailoverOnEmptyResponse
        );

        // Exhausted retries after failover -> terminal failure
        for result in [None, Some(true)] {
            assert_eq!(TurnStepDecision::empty_lookup_result(&c, result), evaluate_empty_response_retry(&c));
        }
        assert_eq!(TurnStepDecision::empty_lookup_result(&c, Some(false)).operation(), TurnOp::SwitchEmpty);
        c.used_failover = true;
        c.empty_nudge_count = MAX_EMPTY_RESPONSE_RETRIES;
        assert_eq!(
            evaluate_turn_model_output(&c, &ctx),
            TurnStepDecision::FailTerminalEmptyResponse {
                max_retries: MAX_EMPTY_RESPONSE_RETRIES,
            }
        );
    }

    #[test]
    fn turn_fsm_enforces_passive_exit_contract_for_explicit_and_implicit() {
        // Explicit agent returning plain text without closing/delegating -> 2 nudges then explicit failure
        let mut explicit_ctx = base_ctx();
        explicit_ctx.has_text = true;
        let mut c = TurnStepCounters::default();
        assert!(matches!(
            evaluate_turn_model_output(&c, &explicit_ctx),
            TurnStepDecision::NudgeExitContract {
                next_authority_count: 1,
                for_non_explicit: false,
                ..
            }
        ));
        // An auxiliary summary does not satisfy the pending exit contract.
        for _ in 0..MAX_AUTHORITY_NUDGES {
            c.transition(TurnOp::CallModel).unwrap();
            c.transition(evaluate_turn_model_output(&c, &explicit_ctx).operation()).unwrap();
            c.transition(TurnOp::CallModel).unwrap();
            c.transition(TurnOp::RotateCheckpoint).unwrap();
        }
        assert_eq!(
            evaluate_turn_model_output(&c, &explicit_ctx),
            TurnStepDecision::FailMissingExitContract {
                for_non_explicit: false
            }
        );

        // With active inflight delegation -> plain text completes cleanly (no spurious failure)
        explicit_ctx.output_facts.disposition = OutputDisposition::FinishDelegated;
        explicit_ctx.output_facts.shared = true;
        assert_eq!(
            evaluate_turn_model_output(&c, &explicit_ctx),
            TurnStepDecision::CompletePlainText(OutputEffect::WaitForDelegations { display: true })
        );

        // Implicit worker without delegation or timer -> non-explicit nudge/fail
        let mut implicit_ctx = base_ctx();
        implicit_ctx.has_text = true;
        implicit_ctx.output_facts.authority.role = ConsoleAgentRole::Implicit;
        implicit_ctx.output_facts.has_agent_creator = true;
        c.authority_nudge_count = 0;
        assert!(matches!(
            evaluate_turn_model_output(&c, &implicit_ctx),
            TurnStepDecision::NudgeExitContract {
                next_authority_count: 1,
                for_non_explicit: true,
                ..
            }
        ));
        // With pending timer -> completes cleanly
        implicit_ctx.output_facts.has_pending_timer = true;
        assert_eq!(
            evaluate_turn_model_output(&c, &implicit_ctx),
            TurnStepDecision::CompletePlainText(OutputEffect::WaitForTimer)
        );
    }

    #[test]
    fn turn_fsm_isolates_enabled_ops_and_error_decisions() {
        let exec_ops = enabled_turn_operations(TurnLoopState::ExecutingTools);
        assert!(exec_ops.iter().find(|o| o.op == TurnOp::ExecuteTools).unwrap().enabled);
        assert!(!exec_ops.iter().find(|o| o.op == TurnOp::CallModel).unwrap().enabled);
        assert!(!exec_ops.iter().find(|o| o.op == TurnOp::Finalize).unwrap().enabled);

        assert_eq!(
            evaluate_turn_error_transition(TurnErrorKind::Aborted, true),
            TurnErrorDecision::Abort
        );
        assert_eq!(
            evaluate_turn_error_transition(TurnErrorKind::StreamDecode, true),
            TurnErrorDecision::Failover { delay_secs: 2 }
        );
        assert_eq!(
            evaluate_turn_error_transition(TurnErrorKind::StreamDecode, false),
            TurnErrorDecision::FailTerminal
        );
    }
}
