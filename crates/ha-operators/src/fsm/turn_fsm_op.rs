// @evolution:slow-bedrock
//! Pure Finite-State-Machine (FSM) Operator for the Live Model Inference Turn Loop.
//!
//! Strictly separates:
//! 1. `enabled_turn_operations(state)` — which runtime step operations are legal in each turn phase
//! 2. `evaluate_turn_model_output(counters, ctx)` — pure deterministic step transition after a model response
//! 3. `TurnStepCounters::error_plan` — submission retry budget and per-step provider selection
//! 4. Pure safety circuit breakers (`check_anti_spin_breaker`, `detect_runaway_tool_spin`)
//!
//! Zero IO, zero async, zero KV-cache mutations. Preserves append-only messages and fixed per-turn tool prefix.

use super::error_fsm_op::{classify_error_kind, ErrorKind};
use super::object_coupling_table::{OutputContract, OutputEffect, OutputFacts};
use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_is_op_enabled,
    TransitionRule,
};
use super::EnabledOp;
use crate::retry_op::{MAX_TRANSIENT_RETRIES, TRANSIENT_RETRIES_BEFORE_FAILOVER};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnFsmPolicy {
    pub anti_spin_window_ms: i64,
    pub anti_spin_max_starts: usize,
    pub max_empty_response_retries: u8,
    pub max_authority_nudges: u8,
}

// @table:decisions object=TurnFsmPolicy module=turn_fsm_op
pub const TURN_FSM_POLICY_TABLE: &[TurnFsmPolicy] = &[TurnFsmPolicy {
    anti_spin_window_ms: 120_000,
    anti_spin_max_starts: 6,
    max_empty_response_retries: 5,
    max_authority_nudges: 2,
}];

pub const ANTI_SPIN_WINDOW_MS: i64 = TURN_FSM_POLICY_TABLE[0].anti_spin_window_ms;
pub const ANTI_SPIN_MAX_STARTS: usize = TURN_FSM_POLICY_TABLE[0].anti_spin_max_starts;
pub const MAX_EMPTY_RESPONSE_RETRIES: u8 = TURN_FSM_POLICY_TABLE[0].max_empty_response_retries;
pub const MAX_AUTHORITY_NUDGES: u8 = TURN_FSM_POLICY_TABLE[0].max_authority_nudges;

#[derive(Clone, Copy)]
struct EmptyRetryRule {
    attempt: u8,
    delay_secs: u64,
    append_nudge: bool,
}

const EMPTY_RETRIES: &[EmptyRetryRule] = &[
    EmptyRetryRule { attempt: 0, delay_secs: 1, append_nudge: true },
    EmptyRetryRule { attempt: 1, delay_secs: 2, append_nudge: false },
    EmptyRetryRule { attempt: 2, delay_secs: 4, append_nudge: true },
    EmptyRetryRule { attempt: 3, delay_secs: 6, append_nudge: false },
    EmptyRetryRule { attempt: 4, delay_secs: 8, append_nudge: false },
];

pub const EMPTY_RESPONSE_NUDGE_TEXT: &str = "你上一轮返回了空响应（无正文且无工具调用），严禁在未完成目标时静默停止。请立即继续调用工具完成本轮任务，或调用 turn.end / task.close / ask.user 合法收口。";
pub const NON_EXPLICIT_EXIT_NUDGE_TEXT: &str = "严禁静默停机或原地等待：非显式 Agent / Sub-Agent 遇到任何情况只能「往下传」或「往上传」，不能纯文本停下来！请立即调用合同工具：1) 继续拆派子单用 task.create；2) 已完成用 turn.end(outcome=\"succeeded\", summary=\"<必填结果与证据>\") 交还派发者；3) 遇阻塞/需补充信息用 ask.agent(question=\"<阻塞原因与需补充信息>\") 或 permission.request(reason=\"<阻塞原因>\") 向上游派发者提交问题报告。";
pub const EXPLICIT_EXIT_NUDGE_TEXT: &str = "执行权守恒约束：当前任务尚未关闭且没有任何在途子任务或接收方，执行权仍在你手中，你不能仅靠纯文本停下来。请立即选择合法出口之一：1) 调用 task.create / task.handoff 移交执行权；2) 若需用户确认/验收/授权，调用 ask.user(question, options=[...]) 移交执行权给用户；3) 若已完全收口无需确认，调用 task.close 正式关闭任务。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum TurnLoopState {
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
    /// Fail-closed fallback state for any unrecognized or corrupted runtime phase.
    Unknown,
}

/// Canonical alias to unified `ErrorFSM`'s `ErrorKind` (single source of truth).
pub type TurnErrorKind = ErrorKind;

/// Delegates directly to unified `ErrorFSM::classify_error_kind` (zero duplicate logic).
pub fn classify_turn_error_kind(code: &str, _message: &str) -> TurnErrorKind {
    classify_error_kind(code, "")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

declare_ontology_transitions!(
    pub(crate) fn turn_transitions("Turn", TURN_TRANSITIONS: TransitionRule<TurnLoopState, TurnOp>)
);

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
    ontology_enabled_operations(turn_transitions(), state, ALL_TURN_OPS, &(), turn_deny_reason)
}

/// Pure ontology-bound single-edge enablement check for `TurnLoopState`.
pub fn is_turn_op_enabled(state: TurnLoopState, op: TurnOp) -> bool {
    ontology_is_op_enabled(turn_transitions(), state, op, &())
}

/// Retry ordinal at which to consult the configured backup chain using explicit tunables.
pub fn compute_transient_retry_limit_with_tunables(
    used_failover: bool,
    max_transient_retries: usize,
    transient_retries_before_failover: usize,
) -> usize {
    if used_failover {
        max_transient_retries
    } else {
        transient_retries_before_failover
    }
}

/// Retry ordinal at which to consult the configured backup chain.
pub fn compute_transient_retry_limit(used_failover: bool) -> usize {
    compute_transient_retry_limit_with_tunables(
        used_failover,
        MAX_TRANSIENT_RETRIES,
        TRANSIENT_RETRIES_BEFORE_FAILOVER,
    )
}

pub fn evaluate_empty_response_retry_with_max(
    counters: &TurnStepCounters,
    max_empty_response_retries: u8,
) -> TurnStepDecision {
    if counters.empty_nudge_count >= max_empty_response_retries {
        return TurnStepDecision::FailTerminalEmptyResponse {
            max_retries: max_empty_response_retries,
        };
    }
    match appsdk_table_engine::find_rule(EMPTY_RETRIES, |r| {
        r.attempt == counters.empty_nudge_count
    })
    .expect("EMPTY_RETRIES table is mutually exclusive")
    {
        Some(rule) => TurnStepDecision::RetryEmptyResponse {
            next_empty_count: counters.empty_nudge_count.saturating_add(1),
            delay_secs: rule.delay_secs,
            append_nudge: rule.append_nudge,
            nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
        },
        None => {
            let last_delay = EMPTY_RETRIES.last().map_or(8, |r| r.delay_secs);
            TurnStepDecision::RetryEmptyResponse {
                next_empty_count: counters.empty_nudge_count.saturating_add(1),
                delay_secs: last_delay,
                append_nudge: counters.empty_nudge_count % 2 == 0,
                nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
            }
        }
    }
}

pub fn evaluate_empty_response_retry(counters: &TurnStepCounters) -> TurnStepDecision {
    evaluate_empty_response_retry_with_max(counters, MAX_EMPTY_RESPONSE_RETRIES)
}

pub fn evaluate_turn_model_output_with_tunables(
    counters: &TurnStepCounters,
    ctx: &TurnModelOutputContext,
    max_empty_response_retries: u8,
) -> TurnStepDecision {
    let allow_failover_switch = !ctx.output_facts.is_design_agent
        && (!counters.used_failover
            || (ctx.is_ceo_emergency_pool && counters.tried_provider_count < 16));

    #[derive(Clone, Copy)]
    enum OutputClass {
        ToolCalls,
        EmptyFailover,
        EmptyRetry,
        PlainText,
    }
    struct OutputRule {
        matches: fn(&TurnModelOutputContext, &TurnStepCounters, bool) -> bool,
        class: OutputClass,
    }
    const OUTPUT_CLASS_TABLE: &[OutputRule] = &[
        OutputRule {
            matches: |ctx, _, _| ctx.has_tool_calls,
            class: OutputClass::ToolCalls,
        },
        OutputRule {
            matches: |ctx, c, allow_fo| {
                !ctx.has_tool_calls && !ctx.has_text && c.empty_nudge_count >= 2 && allow_fo
            },
            class: OutputClass::EmptyFailover,
        },
        OutputRule {
            matches: |ctx, c, allow_fo| {
                !ctx.has_tool_calls && !ctx.has_text && !(c.empty_nudge_count >= 2 && allow_fo)
            },
            class: OutputClass::EmptyRetry,
        },
        OutputRule {
            matches: |ctx, _, _| !ctx.has_tool_calls && ctx.has_text,
            class: OutputClass::PlainText,
        },
    ];
    let class = appsdk_table_engine::find_rule(OUTPUT_CLASS_TABLE, |r| {
        (r.matches)(ctx, counters, allow_failover_switch)
    })
    .expect("OUTPUT_CLASS_TABLE is mutually exclusive")
    .expect("OUTPUT_CLASS_TABLE is total")
    .class;

    match class {
        OutputClass::ToolCalls => TurnStepDecision::ExecuteToolCalls,
        OutputClass::EmptyFailover => TurnStepDecision::TryFailoverOnEmptyResponse,
        OutputClass::EmptyRetry => {
            evaluate_empty_response_retry_with_max(counters, max_empty_response_retries)
        }
        OutputClass::PlainText => match ctx.output_facts.resolve(OutputContract::PlainText) {
            OutputEffect::RequireExit { worker } => {
                if counters.authority_nudge_count < MAX_AUTHORITY_NUDGES {
                    TurnStepDecision::NudgeExitContract {
                        next_authority_count: counters.authority_nudge_count.saturating_add(1),
                        for_non_explicit: worker,
                        nudge_text: if worker {
                            NON_EXPLICIT_EXIT_NUDGE_TEXT
                        } else {
                            EXPLICIT_EXIT_NUDGE_TEXT
                        },
                    }
                } else {
                    TurnStepDecision::FailMissingExitContract {
                        for_non_explicit: worker,
                    }
                }
            }
            effect => TurnStepDecision::CompletePlainText(effect),
        },
    }
}

pub fn evaluate_turn_model_output(
    counters: &TurnStepCounters,
    ctx: &TurnModelOutputContext,
) -> TurnStepDecision {
    evaluate_turn_model_output_with_tunables(counters, ctx, MAX_EMPTY_RESPONSE_RETRIES)
}

impl TurnStepDecision {
    /// None means the lookup produced no candidate. Some(true) means
    /// endpoint resolution returned an identity already tried this step.
    pub fn empty_lookup_result_with_max(
        counters: &TurnStepCounters,
        already_tried: Option<bool>,
        max_empty_response_retries: u8,
    ) -> Self {
        match already_tried {
            None | Some(true) => {
                evaluate_empty_response_retry_with_max(counters, max_empty_response_retries)
            }
            Some(false) => TurnStepDecision::TryFailoverOnEmptyResponse,
        }
    }

    pub fn empty_lookup_result(counters: &TurnStepCounters, already_tried: Option<bool>) -> Self {
        Self::empty_lookup_result_with_max(counters, already_tried, MAX_EMPTY_RESPONSE_RETRIES)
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
    Lookup {
        missing: TurnErrorDecision,
        failover_delay_secs: u64,
    },
}

impl TurnErrorPlan {
    pub fn needs_backup(self) -> bool {
        matches!(self, Self::Lookup { .. })
    }

    pub fn resolve(self, available: bool, cancelled: bool) -> TurnErrorDecision {
        use TurnErrorDecision::*;
        let (original, failover_delay_secs) = match self {
            Self::Ready(d) => (d, 0),
            Self::Lookup {
                missing,
                failover_delay_secs,
            } => (missing, failover_delay_secs),
        };
        let outcomes = [
            (cancelled, Abort),
            (
                self.needs_backup() && available,
                Failover {
                    delay_secs: failover_delay_secs,
                },
            ),
            (true, original),
        ];
        outcomes.into_iter().find(|r| r.0).expect("provider lookup outcome").1
    }
}


#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryBudgetEffect {
    Keep,
    Consume,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepCounterEffect {
    Keep,
    Reset,
    Increment,
}

#[derive(Clone, Copy)]
pub struct TurnOpCounterEffectRule {
    pub op: TurnOp,
    retry_budget: RetryBudgetEffect,
    step_retries: StepCounterEffect,
    empty_nudge: StepCounterEffect,
    authority_nudge: StepCounterEffect,
    set_used_failover: bool,
    advance_step_index: bool,
}

pub const TURN_OP_COUNTER_EFFECT_TABLE: &[TurnOpCounterEffectRule] = &[
    TurnOpCounterEffectRule {
        op: TurnOp::Retry,
        retry_budget: RetryBudgetEffect::Consume,
        step_retries: StepCounterEffect::Increment,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Failover,
        retry_budget: RetryBudgetEffect::Consume,
        step_retries: StepCounterEffect::Reset,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: true,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::SwitchEmpty,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Reset,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: true,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Empty,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Increment,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::RotateCheckpoint,
        // A mid-turn compaction rotates the window but does not start a new delivery:
        // refilling the budget here let one turn retry 10x per compaction.
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Reset,
        empty_nudge: StepCounterEffect::Reset,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::ExecuteTools,
        // The transient-retry budget is per submitted delivery, not per tool step: a tool call
        // must not refill it, otherwise one turn can retry 10x per step and still claim "at most
        // 10 backoff retries" (BUG-2026-1218-R1b).
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Reset,
        empty_nudge: StepCounterEffect::Reset,
        authority_nudge: StepCounterEffect::Reset,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Nudge,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Reset,
        empty_nudge: StepCounterEffect::Reset,
        authority_nudge: StepCounterEffect::Increment,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Finish,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Reset,
        empty_nudge: StepCounterEffect::Reset,
        authority_nudge: StepCounterEffect::Reset,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::CallModel,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: true,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::CompactContext,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Abort,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Fail,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
    TurnOpCounterEffectRule {
        op: TurnOp::Finalize,
        retry_budget: RetryBudgetEffect::Keep,
        step_retries: StepCounterEffect::Keep,
        empty_nudge: StepCounterEffect::Keep,
        authority_nudge: StepCounterEffect::Keep,
        set_used_failover: false,
        advance_step_index: false,
    },
];

impl TurnStepCounters {
    pub fn request_index(&self) -> usize {
        self.step_index + usize::from(matches!(self.phase, TurnLoopState::Preparing | TurnLoopState::NudgingExitContract))
    }

    pub fn error_plan_with_tunables(
        &self,
        kind: ErrorKind,
        retryable: bool,
        design: bool,
        cancelled: bool,
        max_transient_retries: usize,
        transient_retries_before_failover: usize,
    ) -> TurnErrorPlan {
        use TurnErrorDecision as D;
        let client_4xx_retryable = design && kind == ErrorKind::Client4xx && self.step_retries < 1;
        let effective_retryable = retryable || client_4xx_retryable;
        let terminal = self.retry_budget.exhausted()
            || self.retry_budget.used() >= max_transient_retries
            || matches!(kind, ErrorKind::NonRetryableConfig | ErrorKind::ToolFailure);
        let aborted = cancelled || kind == ErrorKind::Aborted;
        let switch_due = self.step_retries
            >= compute_transient_retry_limit_with_tunables(
                self.used_failover,
                max_transient_retries,
                transient_retries_before_failover,
            );

        #[derive(Clone, Copy)]
        struct ErrRule {
            aborted: bool,
            terminal: Option<bool>,
            design: Option<bool>,
            switch_due: Option<bool>,
            retryable: Option<bool>,
            can_lookup: bool,
            missing: D,
        }
        const RULES: &[ErrRule] = &[
            ErrRule {
                aborted: true, terminal: None, design: None, switch_due: None, retryable: None,
                can_lookup: false, missing: D::Abort,
            },
            ErrRule {
                aborted: false, terminal: Some(true), design: None, switch_due: None, retryable: None,
                can_lookup: false, missing: D::FailTerminal,
            },
            ErrRule {
                aborted: false, terminal: Some(false), design: Some(true), switch_due: None, retryable: Some(true),
                can_lookup: false, missing: D::Retry,
            },
            ErrRule {
                aborted: false, terminal: Some(false), design: Some(true), switch_due: None, retryable: Some(false),
                can_lookup: false, missing: D::FailTerminal,
            },
            ErrRule {
                aborted: false, terminal: Some(false), design: Some(false), switch_due: Some(true), retryable: Some(true),
                can_lookup: true, missing: D::Retry,
            },
            ErrRule {
                aborted: false, terminal: Some(false), design: Some(false), switch_due: Some(true), retryable: Some(false),
                can_lookup: true, missing: D::FailTerminal,
            },
            ErrRule {
                aborted: false, terminal: Some(false), design: Some(false), switch_due: Some(false), retryable: Some(true),
                can_lookup: false, missing: D::Retry,
            },
            ErrRule {
                aborted: false, terminal: Some(false), design: Some(false), switch_due: Some(false), retryable: Some(false),
                can_lookup: true, missing: D::FailTerminal,
            },
        ];
        let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
        let rule = appsdk_table_engine::find_rule(RULES, |r| {
            r.aborted == aborted
                && m(r.terminal, terminal)
                && m(r.design, design)
                && m(r.switch_due, switch_due)
                && m(r.retryable, effective_retryable)
        })
        .expect("ERROR_DECISION_RULES is mutually exclusive")
        .expect("ERROR_DECISION_RULES is total");
        let failover_delay_secs = if kind == ErrorKind::Client4xx { 0 } else { 2 };
        if rule.can_lookup {
            TurnErrorPlan::Lookup {
                missing: rule.missing,
                failover_delay_secs,
            }
        } else {
            TurnErrorPlan::Ready(rule.missing)
        }
    }

    pub fn error_plan(
        &self,
        kind: ErrorKind,
        retryable: bool,
        design: bool,
        cancelled: bool,
    ) -> TurnErrorPlan {
        self.error_plan_with_tunables(
            kind,
            retryable,
            design,
            cancelled,
            MAX_TRANSIENT_RETRIES,
            TRANSIENT_RETRIES_BEFORE_FAILOVER,
        )
    }

    pub fn transition(&mut self, op: TurnOp) -> Result<(), String> {
        let next = match turn_transitions().transition(self.phase, op, &()) {
            Ok(to) => to,
            Err("ONTOLOGY_TRANSITION_MISSING") => {
                return Err(format!(
                    "{} (from {:?} on {:?})",
                    turn_deny_reason(self.phase, op),
                    self.phase,
                    op
                ));
            }
            Err(e) => return Err(format!("TURN_TRANSITIONS conflict: {e}")),
        };

        let rule = appsdk_table_engine::find_rule(TURN_OP_COUNTER_EFFECT_TABLE, |r| r.op == op)
            .map_err(|e| format!("TURN_OP_COUNTER_EFFECT_TABLE conflict: {e}"))?
            .ok_or_else(|| format!("TURN_OP_COUNTER_EFFECT_TABLE missing rule for {op:?}"))?;

        match rule.retry_budget {
            RetryBudgetEffect::Consume => {
                if self.retry_budget.admit(true).is_none() {
                    return Err("本次提交的暂态重试额度已用完".to_string());
                }
            }
            RetryBudgetEffect::Keep => {}
        }
        match rule.step_retries {
            StepCounterEffect::Reset => self.step_retries = 0,
            StepCounterEffect::Increment => self.step_retries += 1,
            StepCounterEffect::Keep => {}
        }
        match rule.empty_nudge {
            StepCounterEffect::Reset => self.empty_nudge_count = 0,
            StepCounterEffect::Increment => self.empty_nudge_count += 1,
            StepCounterEffect::Keep => {}
        }
        match rule.authority_nudge {
            StepCounterEffect::Reset => self.authority_nudge_count = 0,
            StepCounterEffect::Increment => self.authority_nudge_count += 1,
            StepCounterEffect::Keep => {}
        }
        if rule.set_used_failover {
            self.used_failover = true;
        }
        if rule.advance_step_index {
            self.step_index = self.request_index();
        }
        self.phase = next;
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
        let op = appsdk_table_engine::find_rule(AFTER, |&(s, e, a, _)| (s, e, a) == (self.phase, ended, aborted)).expect("unique table rule")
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
            .is_some_and(|row| SPIN_PAIRS.iter().any(|pair| pair.0 == row.name))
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
    (appsdk_table_engine::find_rule(SPIN_PAIRS, |p| *p == pair).expect("unique table rule").is_some() && tail.as_chunks::<2>().0.iter().all(|chunk| chunk == &tail[..2]))
        .then(|| "检测到单轮内连续 3 轮 task.create ↔ task.close 空转死循环，框架已触发熔断并终止本轮执行，防止无限消耗 token。".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_retry_and_empty_response_tunables_alter_decisions() {
        let mut c = TurnStepCounters {
            empty_nudge_count: 2,
            ..Default::default()
        };
        assert!(matches!(
            evaluate_empty_response_retry_with_max(&c, 2),
            TurnStepDecision::FailTerminalEmptyResponse { max_retries: 2 }
        ));
        assert!(matches!(
            evaluate_empty_response_retry_with_max(&c, 6),
            TurnStepDecision::RetryEmptyResponse { next_empty_count: 3, .. }
        ));
        c.empty_nudge_count = 5;
        assert!(matches!(
            evaluate_empty_response_retry_with_max(&c, 6),
            TurnStepDecision::RetryEmptyResponse { next_empty_count: 6, .. }
        ));
        assert!(matches!(
            evaluate_empty_response_retry_with_max(&c, 5),
            TurnStepDecision::FailTerminalEmptyResponse { max_retries: 5 }
        ));

        let c_failover = TurnStepCounters {
            step_retries: 1,
            used_failover: false,
            ..Default::default()
        };
        assert!(!c_failover
            .error_plan_with_tunables(ErrorKind::Upstream5xx, true, false, false, 10, 3)
            .needs_backup());
        assert!(c_failover
            .error_plan_with_tunables(ErrorKind::Upstream5xx, true, false, false, 10, 1)
            .needs_backup());
        assert_eq!(compute_transient_retry_limit_with_tunables(true, 4, 1), 4);
        assert_eq!(compute_transient_retry_limit_with_tunables(false, 4, 1), 1);

        let mut c_exhaust = TurnStepCounters::default();
        c_exhaust.retry_budget.admit(true);
        c_exhaust.retry_budget.admit(true);
        assert_eq!(
            c_exhaust
                .error_plan_with_tunables(ErrorKind::Upstream5xx, true, false, false, 2, 1)
                .resolve(false, false),
            TurnErrorDecision::FailTerminal
        );
    }
}

