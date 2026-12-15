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
pub const MAX_EMPTY_RESPONSE_RETRIES: u8 = EMPTY_RETRIES.len() as u8;
pub const MAX_AUTHORITY_NUDGES: u8 = 2;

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

/// Retry ordinal at which to consult the configured backup chain. The request
/// retains its original budget even if no provider can take over.
pub fn compute_transient_retry_limit(used_failover: bool) -> usize {
    const BEFORE_SWITCH: &[(bool, usize)] = &[(false, 3), (true, crate::retry_op::MAX_TRANSIENT_RETRIES)];
    select(BEFORE_SWITCH, |r| r.0 == used_failover).expect("both provider phases").1
}

const EMPTY_RETRIES: &[(usize, (u64, bool))] = &[
    (0, (1, true)), (1, (2, false)), (2, (4, true)), (3, (6, false)), (4, (8, false)),
];

pub fn evaluate_empty_response_retry(counters: &TurnStepCounters) -> TurnStepDecision {
    match select(EMPTY_RETRIES, |r| r.0 == counters.empty_nudge_count as usize).map(|r| r.1) {
        Some((delay_secs, append_nudge)) => TurnStepDecision::RetryEmptyResponse {
            next_empty_count: counters.empty_nudge_count + 1,
            delay_secs,
            append_nudge,
            nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
        },
        None => TurnStepDecision::FailTerminalEmptyResponse { max_retries: MAX_EMPTY_RESPONSE_RETRIES },
    }
}

#[derive(Clone, Copy)]
enum OutputAction { Tools, Empty, Switch, ResolveExit }

/// First matching row wins. Delegation, timer and creator facts are distinct
/// because a worker cannot stop solely because it has a creator.
const OUTPUT_RULES: &[(fn(&TurnStepCounters, &TurnModelOutputContext) -> bool, OutputAction)] = &[
    (|_, f| f.has_tool_calls, OutputAction::Tools),
    (|s, f| !f.has_text && s.empty_nudge_count >= 2 && !f.output_facts.is_design_agent
        && (!s.used_failover || (f.is_ceo_emergency_pool && s.tried_provider_count < 16)), OutputAction::Switch),
    (|_, f| !f.has_text, OutputAction::Empty),
    (|_, f| f.has_text, OutputAction::ResolveExit),
];

pub fn evaluate_turn_model_output(
    counters: &TurnStepCounters,
    ctx: &TurnModelOutputContext,
) -> TurnStepDecision {
    use OutputAction::*;
    match ordered(OUTPUT_RULES, |(guard, _)| guard(counters, ctx))
        .expect("output rules cover every model result").1 {
        Tools => TurnStepDecision::ExecuteToolCalls,
        Empty => evaluate_empty_response_retry(counters),
        Switch => TurnStepDecision::TryFailoverOnEmptyResponse,
        ResolveExit => match ctx.output_facts.resolve(OutputContract::PlainText) {
            OutputEffect::RequireExit { worker } => {
                const EXIT: &[(bool, bool, Option<&str>)] = &[
                    (true, true, None), (true, false, None),
                    (false, true, Some(NON_EXPLICIT_EXIT_NUDGE_TEXT)),
                    (false, false, Some(EXPLICIT_EXIT_NUDGE_TEXT)),
                ];
                let limit = counters.authority_nudge_count >= MAX_AUTHORITY_NUDGES;
                match select(EXIT, |r| (r.0, r.1) == (limit, worker)).expect("exit matrix").2 {
                    None => TurnStepDecision::FailMissingExitContract { for_non_explicit: worker },
                    Some(nudge_text) => TurnStepDecision::NudgeExitContract {
                        next_authority_count: counters.authority_nudge_count + 1,
                        for_non_explicit: worker,
                        nudge_text,
                    },
                }
            },
            effect => TurnStepDecision::CompletePlainText(effect),
        },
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

fn provider_plan(kind: ErrorKind, missing: TurnErrorDecision) -> TurnErrorPlan {
    use TurnErrorDecision::*;
    const ROUTE: &[(ErrorKind, TurnErrorDecision)] = &[
        (ErrorKind::Aborted, Abort),
        (ErrorKind::NonRetryableConfig, FailTerminal),
        (ErrorKind::ToolFailure, FailTerminal),
    ];
    select(ROUTE, |r| r.0 == kind)
        .map_or(TurnErrorPlan::Lookup { missing }, |r| TurnErrorPlan::Ready(r.1))
}

pub fn evaluate_turn_error_transition(kind: TurnErrorKind, has_fallback: bool) -> TurnErrorDecision {
    provider_plan(kind, TurnErrorDecision::FailTerminal).resolve(has_fallback, false)
}

impl TurnStepCounters {
    pub fn request_index(&self) -> usize {
        self.step_index + usize::from(matches!(self.phase, TurnLoopState::Preparing | TurnLoopState::NudgingExitContract))
    }

    pub fn error_decision(&self, kind: ErrorKind, retryable: bool, design: bool, backup: bool) -> TurnErrorDecision {
        self.error_plan(kind, retryable, design, false).resolve(backup, false)
    }

    pub fn error_plan(&self, kind: ErrorKind, retryable: bool, design: bool, cancelled: bool) -> TurnErrorPlan {
        use super::error_fsm_op::{evaluate_retry_policy, ErrorRetryDecision::*};
        use TurnErrorDecision as D;
        use TurnErrorPlan::Ready;
        let policy = evaluate_retry_policy(kind, self.step_retries.saturating_add(1), self.used_failover, design);
        struct Facts {
            cancel: bool,
            exhausted: bool,
            switch_due: bool,
            can_retry: bool,
            design: bool,
            kind: ErrorKind,
        }
        const ACTIONS: &[(fn(&Facts) -> bool, fn(&Facts) -> TurnErrorPlan)] = &[
            (|f| f.cancel, |_| Ready(D::Abort)),
            (|f| f.exhausted, |_| Ready(D::FailTerminal)),
            (|f| f.can_retry && (f.design || !f.switch_due), |_| Ready(D::Retry)),
            (|f| f.design, |_| Ready(D::FailTerminal)),
            (|f| f.can_retry, |f| provider_plan(f.kind, D::Retry)),
            (|_| true, |f| provider_plan(f.kind, D::FailTerminal)),
        ];
        let facts = Facts {
            cancel: cancelled || matches!(policy, Abort),
            exhausted: self.retry_budget.exhausted() || matches!(policy, Exhausted { .. }),
            switch_due: self.step_retries >= compute_transient_retry_limit(self.used_failover),
            can_retry: matches!(policy, Retry { .. }) && (retryable || (design && kind == ErrorKind::Client4xx)),
            design, kind,
        };
        let (_, plan) = ordered(ACTIONS, |(guard, _)| guard(&facts)).expect("complete turn error policy");
        plan(&facts)
    }

    pub fn transition(&mut self, op: TurnOp) -> Result<(), String> {
        let next = super::table_engine::table_evaluate_transition(
            self.phase, op, TURN_TRANSITIONS, turn_deny_reason,
        )?;
        use TurnOp::*;
        // Effects are keyed by the admitted operation. Empty recoveries are
        // part of the same request and never replenish transient retries.
        match op {
            Retry | Failover => {
                self.retry_budget.consume().ok_or("本次提交的暂态重试额度已用完")?;
                self.step_retries += 1;
                self.used_failover |= op == Failover;
            }
            SwitchEmpty => {
                self.used_failover = true;
                self.empty_nudge_count = 0;
            }
            Empty => self.empty_nudge_count += 1,
            // The summary completed its transport step, not the pending model action.
            RotateCheckpoint => self.step_retries = 0,
            ExecuteTools | Nudge | Finish => {
                self.empty_nudge_count = 0;
                self.step_retries = 0;
                self.authority_nudge_count = if op == Nudge { self.authority_nudge_count + 1 } else { 0 };
            }
            CallModel => self.step_index = self.request_index(),
            CompactContext | Abort | Fail | Finalize => {}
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
