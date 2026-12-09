//! Pure Finite-State-Machine (FSM) Operator for the Live Model Inference Turn Loop.
//!
//! Strictly separates:
//! 1. `enabled_turn_operations(state)` — which runtime step operations are legal in each turn phase
//! 2. `evaluate_turn_model_output(counters, ctx)` — pure deterministic step transition after a model response
//! 3. `evaluate_turn_provider_error(aborted, can_failover)` — pure deterministic error/failover transition
//! 4. Pure safety circuit breakers (`check_anti_spin_breaker`, `detect_runaway_tool_spin`)
//!
//! Zero IO, zero async, zero KV-cache mutations. Preserves append-only messages and fixed per-turn tool prefix.

use super::EnabledOp;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const ANTI_SPIN_WINDOW_MS: i64 = 120_000;
pub const ANTI_SPIN_MAX_STARTS: usize = 6;
pub const MAX_EMPTY_RESPONSE_RETRIES: u8 = 5;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnErrorKind {
    Aborted,
    StreamDecode,
    StreamIdleTimeout,
    HeaderTimeout,
    RateLimited,
    Network,
    Upstream5xx,
    Client4xx,
    Unknown,
}

/// Pure deterministic classifier mapping any provider/runtime error into a canonical `TurnErrorKind`.
/// Any unrecognized code/message explicitly lands in `TurnErrorKind::Unknown` instead of being dropped.
pub fn classify_turn_error_kind(code: &str, message: &str) -> TurnErrorKind {
    let c = code.trim().to_ascii_lowercase();
    let m = message.to_ascii_lowercase();
    if c == "task.aborted" || m.contains("cancelled") || m.contains("aborted") {
        TurnErrorKind::Aborted
    } else if c == "provider.stream_error" || m.contains("error decoding response body") || m.contains("sse stream read error") {
        TurnErrorKind::StreamDecode
    } else if c == "provider.stream_idle_timeout" || m.contains("stream idle timeout") {
        TurnErrorKind::StreamIdleTimeout
    } else if c == "provider.header_timeout" || m.contains("header timeout") {
        TurnErrorKind::HeaderTimeout
    } else if c.contains("429") || m.contains("rate limit") || m.contains("too many requests") {
        TurnErrorKind::RateLimited
    } else if c == "provider.network" || m.contains("connection refused") || m.contains("dns") {
        TurnErrorKind::Network
    } else if c.starts_with("provider.5") || m.contains("http 50") || m.contains("bad gateway") {
        TurnErrorKind::Upstream5xx
    } else if c.starts_with("provider.4") {
        TurnErrorKind::Client4xx
    } else {
        TurnErrorKind::Unknown
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOp {
    CompactContext,
    CallModel,
    ExecuteTools,
    Nudge,
    Failover,
    Finalize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TurnStepCounters {
    pub step_index: usize,
    pub empty_nudge_count: u8,
    pub authority_nudge_count: u8,
    pub used_failover: bool,
    pub tried_provider_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnModelOutputContext {
    pub has_tool_calls: bool,
    pub has_text: bool,
    pub is_design_agent: bool,
    pub is_non_explicit_worker: bool,
    pub has_agent_creator: bool,
    pub is_already_closed: bool,
    pub has_inflight_delegations: bool,
    pub has_pending_timer: bool,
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
    CompletePlainText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnErrorDecision {
    Abort,
    Failover { delay_secs: u64 },
    FailTerminal,
}

/// Pure per-state operation enablement table for the Turn Loop FSM.
pub fn enabled_turn_operations(state: TurnLoopState) -> Vec<EnabledOp<TurnOp>> {
    let allow_if = |op: TurnOp, cond: bool, reason: &str| {
        if cond {
            EnabledOp::allow(op)
        } else {
            EnabledOp::deny(op, reason)
        }
    };
    vec![
        allow_if(
            TurnOp::CompactContext,
            matches!(state, TurnLoopState::Preparing | TurnLoopState::CallingModel),
            "仅在准备或调用模型前允许压缩上下文",
        ),
        allow_if(
            TurnOp::CallModel,
            matches!(
                state,
                TurnLoopState::Preparing
                    | TurnLoopState::CallingModel
                    | TurnLoopState::RecoveringEmptyResponse
                    | TurnLoopState::NudgingExitContract
                    | TurnLoopState::FailingOver
            ),
            "当前轮次阶段不允许发起模型请求",
        ),
        allow_if(
            TurnOp::ExecuteTools,
            state == TurnLoopState::ExecutingTools,
            "仅在模型返回工具调用后进入工具执行阶段",
        ),
        allow_if(
            TurnOp::Nudge,
            matches!(
                state,
                TurnLoopState::RecoveringEmptyResponse | TurnLoopState::NudgingExitContract
            ),
            "仅在空响应或缺失收口合同时允许追加提醒",
        ),
        allow_if(
            TurnOp::Failover,
            matches!(
                state,
                TurnLoopState::RecoveringEmptyResponse | TurnLoopState::FailingOver
            ),
            "仅在失败或连续空响应阶段允许主备切换",
        ),
        allow_if(
            TurnOp::Finalize,
            matches!(
                state,
                TurnLoopState::Finalizing
                    | TurnLoopState::Done
                    | TurnLoopState::Failed
                    | TurnLoopState::Aborted
                    | TurnLoopState::Unknown
            ),
            "仅在轮次终止收口或 Unknown 保护态允许执行 Finalize",
        ),
    ]
}

/// Pure retry-limit selector: primary retries 3 times on transient errors before backup failover;
/// once on backup (or no backup), retries up to 10 times.
pub fn compute_transient_retry_limit(used_failover: bool) -> usize {
    if !used_failover { 3 } else { 10 }
}

/// Pure helper deciding whether empty-response failover should be attempted before another retry.
pub fn should_try_failover_on_empty(counters: &TurnStepCounters, is_ceo_emergency_pool: bool) -> bool {
    counters.empty_nudge_count >= 2
        && (!counters.used_failover || (is_ceo_emergency_pool && counters.tried_provider_count < 16))
}

/// Pure retry decision after empty-response failover was either skipped or had no available fallback.
pub fn evaluate_empty_response_retry(counters: &TurnStepCounters) -> TurnStepDecision {
    if counters.empty_nudge_count < MAX_EMPTY_RESPONSE_RETRIES {
        let next = counters.empty_nudge_count + 1;
        let delay_secs = match next {
            1 => 1,
            2 => 2,
            3 => 4,
            4 => 6,
            _ => 8,
        };
        TurnStepDecision::RetryEmptyResponse {
            next_empty_count: next,
            delay_secs,
            append_nudge: next == 1 || next == 3,
            nudge_text: EMPTY_RESPONSE_NUDGE_TEXT,
        }
    } else {
        TurnStepDecision::FailTerminalEmptyResponse {
            max_retries: MAX_EMPTY_RESPONSE_RETRIES,
        }
    }
}

/// Pure deterministic FSM step transition evaluator after receiving a model response.
pub fn evaluate_turn_model_output(
    counters: &TurnStepCounters,
    ctx: &TurnModelOutputContext,
) -> TurnStepDecision {
    // 1. Empty response (no text AND no tool calls)
    if !ctx.has_tool_calls && !ctx.has_text {
        if should_try_failover_on_empty(counters, ctx.is_ceo_emergency_pool) {
            return TurnStepDecision::TryFailoverOnEmptyResponse;
        }
        return evaluate_empty_response_retry(counters);
    }

    // 2. Model emitted tool calls -> enter tool execution stage
    if ctx.has_tool_calls {
        return TurnStepDecision::ExecuteToolCalls;
    }

    // 3. Plain text with zero tool calls -> enforce Execution-Authority Conservation Law
    if ctx.is_non_explicit_worker
        && !ctx.is_already_closed
        && !ctx.has_inflight_delegations
        && !ctx.has_pending_timer
    {
        if counters.authority_nudge_count < MAX_AUTHORITY_NUDGES {
            return TurnStepDecision::NudgeExitContract {
                next_authority_count: counters.authority_nudge_count + 1,
                for_non_explicit: true,
                nudge_text: NON_EXPLICIT_EXIT_NUDGE_TEXT,
            };
        }
        return TurnStepDecision::FailMissingExitContract {
            for_non_explicit: true,
        };
    }

    if !ctx.is_design_agent
        && !ctx.has_agent_creator
        && !ctx.is_already_closed
        && !ctx.has_inflight_delegations
    {
        if counters.authority_nudge_count < MAX_AUTHORITY_NUDGES {
            return TurnStepDecision::NudgeExitContract {
                next_authority_count: counters.authority_nudge_count + 1,
                for_non_explicit: false,
                nudge_text: EXPLICIT_EXIT_NUDGE_TEXT,
            };
        }
        return TurnStepDecision::FailMissingExitContract {
            for_non_explicit: false,
        };
    }

    TurnStepDecision::CompletePlainText
}

/// Pure error/failover transition decision when a provider call fails after retry budget is exhausted.
pub fn evaluate_turn_provider_error(aborted: bool, has_fallback: bool) -> TurnErrorDecision {
    let kind = if aborted {
        TurnErrorKind::Aborted
    } else {
        TurnErrorKind::Unknown
    };
    evaluate_turn_error_transition(kind, has_fallback)
}

/// Pure typed error/failover transition evaluator with explicit `TurnErrorKind::Unknown` handling:
/// - `Aborted` -> `Abort`
/// - `Client4xx` -> `Failover` if backup exists, otherwise `FailTerminal`
/// - `StreamDecode | StreamIdleTimeout | HeaderTimeout | RateLimited | Network | Upstream5xx | Unknown`
///   -> `Failover` if backup exists, otherwise `FailTerminal` (never silently swallowed or stuck).
pub fn evaluate_turn_error_transition(
    kind: TurnErrorKind,
    has_fallback: bool,
) -> TurnErrorDecision {
    match kind {
        TurnErrorKind::Aborted => TurnErrorDecision::Abort,
        TurnErrorKind::StreamDecode
        | TurnErrorKind::StreamIdleTimeout
        | TurnErrorKind::HeaderTimeout
        | TurnErrorKind::RateLimited
        | TurnErrorKind::Network
        | TurnErrorKind::Upstream5xx
        | TurnErrorKind::Client4xx
        | TurnErrorKind::Unknown => {
            if has_fallback {
                TurnErrorDecision::Failover { delay_secs: 2 }
            } else {
                TurnErrorDecision::FailTerminal
            }
        }
    }
}

/// Pure framework-level anti-spin circuit breaker: trips if the same task starts >= `max_starts`
/// times within `window_ms`.
pub fn check_anti_spin_breaker(
    timestamps: &mut VecDeque<i64>,
    now_ms: i64,
    window_ms: i64,
    max_starts: usize,
) -> Option<usize> {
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

/// Pure runaway in-turn tool-spin detector (`task.create <-> task.close` 3x ping-pong).
pub fn detect_runaway_tool_spin(trace: &[String]) -> Option<String> {
    if trace.len() < 6 {
        return None;
    }
    let tail = &trace[trace.len() - 6..];
    let is_create = |s: &str| s.starts_with("task.create(") || s.starts_with("task.create:");
    let is_close = |s: &str| s.starts_with("task.close(") || s.starts_with("task.close:");
    let create_close_pingpong = (is_create(&tail[0])
        && is_close(&tail[1])
        && is_create(&tail[2])
        && is_close(&tail[3])
        && is_create(&tail[4])
        && is_close(&tail[5]))
        || (is_close(&tail[0])
            && is_create(&tail[1])
            && is_close(&tail[2])
            && is_create(&tail[3])
            && is_close(&tail[4])
            && is_create(&tail[5]));
    if create_close_pingpong {
        return Some(
            "检测到单轮内连续 3 轮 task.create ↔ task.close 空转死循环，框架已触发熔断并终止本轮执行，防止无限消耗 token。"
                .to_string(),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_ctx() -> TurnModelOutputContext {
        TurnModelOutputContext {
            has_tool_calls: false,
            has_text: false,
            is_design_agent: false,
            is_non_explicit_worker: false,
            has_agent_creator: false,
            is_already_closed: false,
            has_inflight_delegations: false,
            has_pending_timer: false,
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
        c.authority_nudge_count = MAX_AUTHORITY_NUDGES;
        assert_eq!(
            evaluate_turn_model_output(&c, &explicit_ctx),
            TurnStepDecision::FailMissingExitContract {
                for_non_explicit: false
            }
        );

        // With active inflight delegation -> plain text completes cleanly (no spurious failure)
        explicit_ctx.has_inflight_delegations = true;
        assert_eq!(
            evaluate_turn_model_output(&c, &explicit_ctx),
            TurnStepDecision::CompletePlainText
        );

        // Implicit worker without delegation or timer -> non-explicit nudge/fail
        let mut implicit_ctx = base_ctx();
        implicit_ctx.has_text = true;
        implicit_ctx.is_non_explicit_worker = true;
        implicit_ctx.has_agent_creator = true;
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
        implicit_ctx.has_pending_timer = true;
        assert_eq!(
            evaluate_turn_model_output(&c, &implicit_ctx),
            TurnStepDecision::CompletePlainText
        );
    }

    #[test]
    fn turn_fsm_isolates_enabled_ops_and_error_decisions() {
        let exec_ops = enabled_turn_operations(TurnLoopState::ExecutingTools);
        assert!(exec_ops.iter().find(|o| o.op == TurnOp::ExecuteTools).unwrap().enabled);
        assert!(!exec_ops.iter().find(|o| o.op == TurnOp::CallModel).unwrap().enabled);
        assert!(!exec_ops.iter().find(|o| o.op == TurnOp::Finalize).unwrap().enabled);

        assert_eq!(evaluate_turn_provider_error(true, true), TurnErrorDecision::Abort);
        assert_eq!(
            evaluate_turn_provider_error(false, true),
            TurnErrorDecision::Failover { delay_secs: 2 }
        );
        assert_eq!(
            evaluate_turn_provider_error(false, false),
            TurnErrorDecision::FailTerminal
        );
        assert_eq!(compute_transient_retry_limit(false), 3);
        assert_eq!(compute_transient_retry_limit(true), 10);
    }
}
