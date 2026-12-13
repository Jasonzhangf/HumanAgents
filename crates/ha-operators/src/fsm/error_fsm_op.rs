//! Pure Unified Error Handling Finite-State-Machine (ErrorFSM) Operator.
//!
//! Single source of truth for ALL runtime error handling across HTTP SSE, AGY CLI,
//! Design sessions, Tool execution, and Terminal Failure Escalation:
//! 1. `enabled_error_operations(state)` — isolated per-state allowed actions (fail-closed on `Unknown`)
//! 2. `classify_error_kind(code, message)` — deterministic error classification with explicit `Unknown`
//! 3. `evaluate_retry_policy(...)` — unified retry/backoff decision (replaces standalone design retry helpers)
//! 4. `evaluate_tool_failure_breaker(...)` — pure consecutive tool failure breaker
//! 5. `evaluate_terminal_escalation(...)` — pure terminal failure routing (Memory defer vs CEO/Parent escalation)

use super::table_engine::{table_enabled_operations, TransitionRule};
use super::EnabledOp;
use ha_types::{ConsoleAgentRole, SubagentRole};
use crate::table_rows::{ordered, select};
use serde::{Deserialize, Serialize};

pub const MAX_CONSECUTIVE_TOOL_FAILURES: u8 = 3;
pub const DESIGN_MAX_RETRY_ATTEMPTS: usize = crate::retry_op::MAX_TRANSIENT_RETRIES;
pub const DESIGN_MAX_4XX_RETRY_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorHandlingState {
    Idle,
    Retrying,
    FailingOver,
    ToolBreakerTripped,
    Escalating,
    DeferredClosed,
    TerminalFailed,
    Aborted,
    /// Fail-closed state for any unrecognized/corrupted error handling phase.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorOp {
    Retry,
    Failover,
    InjectToolBreakerNudge,
    EscalateToCeoAndParent,
    DeferMemoryFailure,
    Abort,
    FailTerminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Aborted,
    StreamDecode,
    StreamIdleTimeout,
    HeaderTimeout,
    RateLimited,
    Network,
    Upstream5xx,
    Client4xx,
    NonRetryableConfig,
    ToolFailure,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorRetryDecision {
    Retry { delay_secs: u64, max_attempts: usize },
    StopNoRetry,
    Exhausted { max_attempts: usize },
    Abort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolFailureDecision {
    Continue,
    TripAndNudge { nudge_text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEscalationInput<'a> {
    pub task_id: &'a str,
    pub holder: &'a str,
    pub creator_id: Option<&'a str>,
    pub dispatch_purpose: Option<ha_types::DispatchPurposeKind>,
    pub subagent_role: Option<SubagentRole>,
    pub parent_task_id: Option<&'a str>,
    pub parent_is_live: bool,
    pub err_summary: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEscalationMode {
    /// Memory Agent is strictly independent: write deferred-failure record and close cleanly
    /// without waking CEO, parent, or human.
    DeferMemoryClose,
    /// Standard business task/subagent: report to Active CEO (unless monitor), wake live parent,
    /// and return execution ownership to creator (never synthesize a human approval).
    EscalateAndReturnOwnership,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEscalationPlan {
    pub mode: TerminalEscalationMode,
    pub report_to_active_ceo: bool,
    pub wake_live_parent: bool,
    pub checkpoint_process_note: &'static str,
    pub parent_role_hint: Option<&'static str>,
    pub parent_escalation_message: Option<String>,
}

pub(crate) const ALL_ERROR_OPS: &[ErrorOp] = &[
    ErrorOp::Retry,
    ErrorOp::Failover,
    ErrorOp::InjectToolBreakerNudge,
    ErrorOp::EscalateToCeoAndParent,
    ErrorOp::DeferMemoryFailure,
    ErrorOp::Abort,
    ErrorOp::FailTerminal,
];

// @table:transitions object=ErrorHandling module=error-handling initial=Idle,ToolBreakerTripped,Escalating,Unknown terminal=TerminalFailed,DeferredClosed,Aborted
pub(crate) const ERROR_TRANSITIONS: &[TransitionRule<ErrorHandlingState, ErrorOp>] = &[
    TransitionRule::new(ErrorHandlingState::Idle, ErrorOp::Retry, ErrorHandlingState::Retrying),
    TransitionRule::new(ErrorHandlingState::Retrying, ErrorOp::Retry, ErrorHandlingState::Retrying),
    TransitionRule::new(ErrorHandlingState::Idle, ErrorOp::Failover, ErrorHandlingState::FailingOver),
    TransitionRule::new(ErrorHandlingState::Retrying, ErrorOp::Failover, ErrorHandlingState::FailingOver),
    TransitionRule::new(ErrorHandlingState::FailingOver, ErrorOp::Failover, ErrorHandlingState::FailingOver),
    TransitionRule::new(ErrorHandlingState::ToolBreakerTripped, ErrorOp::InjectToolBreakerNudge, ErrorHandlingState::Idle),
    TransitionRule::new(ErrorHandlingState::Escalating, ErrorOp::EscalateToCeoAndParent, ErrorHandlingState::TerminalFailed),
    TransitionRule::new(ErrorHandlingState::Retrying, ErrorOp::EscalateToCeoAndParent, ErrorHandlingState::TerminalFailed),
    TransitionRule::new(ErrorHandlingState::FailingOver, ErrorOp::EscalateToCeoAndParent, ErrorHandlingState::TerminalFailed),
    TransitionRule::new(ErrorHandlingState::Escalating, ErrorOp::DeferMemoryFailure, ErrorHandlingState::DeferredClosed),
    TransitionRule::new(ErrorHandlingState::Retrying, ErrorOp::DeferMemoryFailure, ErrorHandlingState::DeferredClosed),
    TransitionRule::new(ErrorHandlingState::FailingOver, ErrorOp::DeferMemoryFailure, ErrorHandlingState::DeferredClosed),
    TransitionRule::new(ErrorHandlingState::Idle, ErrorOp::Abort, ErrorHandlingState::Aborted),
    TransitionRule::new(ErrorHandlingState::Retrying, ErrorOp::Abort, ErrorHandlingState::Aborted),
    TransitionRule::new(ErrorHandlingState::FailingOver, ErrorOp::Abort, ErrorHandlingState::Aborted),
    TransitionRule::new(ErrorHandlingState::ToolBreakerTripped, ErrorOp::Abort, ErrorHandlingState::Aborted),
    TransitionRule::new(ErrorHandlingState::Escalating, ErrorOp::Abort, ErrorHandlingState::Aborted),
    TransitionRule::new(ErrorHandlingState::Escalating, ErrorOp::FailTerminal, ErrorHandlingState::TerminalFailed),
    TransitionRule::new(ErrorHandlingState::TerminalFailed, ErrorOp::FailTerminal, ErrorHandlingState::TerminalFailed),
    TransitionRule::new(ErrorHandlingState::Unknown, ErrorOp::FailTerminal, ErrorHandlingState::TerminalFailed),
];

fn error_deny_reason(_state: ErrorHandlingState, op: ErrorOp) -> &'static str {
    match op {
        ErrorOp::Retry => "仅在初始或重试态允许继续退避重试",
        ErrorOp::Failover => "当前错误处理阶段不允许主备切换",
        ErrorOp::InjectToolBreakerNudge => "仅在工具连续失败熔断态允许注入纠偏提醒",
        ErrorOp::EscalateToCeoAndParent => "当前错误处理阶段不允许终态升级上报",
        ErrorOp::DeferMemoryFailure => "仅在记忆 Agent 失败收口阶段允许延后关闭",
        ErrorOp::Abort => "已终结或 Unknown 态不可执行取消",
        ErrorOp::FailTerminal => "仅在终态升级或 Unknown 保护态允许执行终态收口",
    }
}

/// Pure table-driven isolated operation-enablement query for `ErrorHandlingState`.
/// `Unknown` is strictly fail-closed: only `FailTerminal` is enabled.
pub fn enabled_error_operations(state: ErrorHandlingState) -> Vec<EnabledOp<ErrorOp>> {
    table_enabled_operations(state, ALL_ERROR_OPS, ERROR_TRANSITIONS, error_deny_reason)
}

/// Pure deterministic error classifier mapping any provider/runtime/design/tool error
/// into a canonical `ErrorKind`. Unrecognized codes/messages explicitly map to `ErrorKind::Unknown`.
pub fn classify_error_kind(code: &str, message: &str) -> ErrorKind {
    use ErrorKind::*;
    let code = code.trim().to_ascii_lowercase();
    // Historical Design diagnostics had no code. No internal control decision reads prose.
    if code.is_empty() {
        const LEGACY: &[(&str, ErrorKind)] = &[
            ("未找到 Provider", NonRetryableConfig),
            ("Responses HTTP 404", Client4xx),
            ("Responses SSE stream read error", StreamDecode),
        ];
        return ordered(LEGACY, |(prefix, _)| message.starts_with(prefix))
            .map_or(Unknown, |&(_, kind)| kind);
    }
    const CODES: &[(&str, ErrorKind)] = &[
        ("task.aborted", Aborted),
        ("provider.stream_error", StreamDecode),
        ("provider.parse", StreamDecode),
        ("provider.stream_idle_timeout", StreamIdleTimeout),
        ("provider.header_timeout", HeaderTimeout),
        ("provider.network", Network),
        ("provider.resolve_failed", NonRetryableConfig),
        ("provider.design_pinned_unavailable", NonRetryableConfig),
        ("agy.non_retryable", NonRetryableConfig),
    ];
    const FAMILIES: &[(fn(&str, Option<u16>) -> bool, ErrorKind)] = &[
        (|c, _| c.starts_with("tool."), ToolFailure),
        (|_, s| s == Some(429), RateLimited),
        (|_, s| matches!(s, Some(400..=499)), Client4xx),
        (|_, s| matches!(s, Some(500..=599)), Upstream5xx),
        (|_, _| true, Unknown),
    ];
    let status = code.strip_prefix("provider.").and_then(|s| s.parse().ok());
    select(CODES, |(c, _)| *c == code).map(|row| row.1).unwrap_or_else(|| {
        ordered(FAMILIES, |(guard, _)| guard(&code, status)).expect("error families").1
    })
}

/// Single authoritative predicate determining whether an error `(code, message)` is a
/// provider/model-transport failure (as opposed to tool/contract/abort failure).
pub fn is_provider_error(code: &str, _message: &str) -> bool {
    let code = code.trim();
    const PROVIDER: &[(&str, bool)] = &[
        ("provider.", true), ("UPSTREAM_EMPTY_RESPONSE", false), ("agy.exec_failed", false),
        ("agy.transient", false), ("agy.non_retryable", false),
    ];
    ordered(PROVIDER, |&(key, prefix)| code == key || (prefix && code.starts_with(key))).is_some()
}

/// `failed_attempt` is one-based. A retry after failure ten is request eleven.
/// Design's explicit 4xx allowance counts attempts, not retries.
pub fn evaluate_retry_policy(
    kind: ErrorKind,
    failed_attempt: usize,
    _used_failover: bool,
    is_design: bool,
) -> ErrorRetryDecision {
    use ErrorKind::*;
    use ErrorRetryDecision::*;
    // (kind, design-only, allowed retries, reported limit). Unknown transport
    // codes additionally require the codec's explicit retryable flag.
    const MAX: usize = crate::retry_op::MAX_TRANSIENT_RETRIES;
    const LIMITS: &[(ErrorKind, bool, usize, usize)] = &[
        (Client4xx, true, DESIGN_MAX_4XX_RETRY_ATTEMPTS - 1, DESIGN_MAX_4XX_RETRY_ATTEMPTS),
        (StreamDecode, false, MAX, MAX),
        (StreamIdleTimeout, false, MAX, MAX),
        (HeaderTimeout, false, MAX, MAX),
        (RateLimited, false, MAX, MAX),
        (Network, false, MAX, MAX),
        (Upstream5xx, false, MAX, MAX),
        (Unknown, false, MAX, MAX),
    ];
    let limit = select(LIMITS, |&(k, design_only, ..)| k == kind && (!design_only || is_design));
    enum Action { Cancel, Stop, Limit, Backoff }
    const ACTIONS: &[(fn(ErrorKind, Option<usize>, usize) -> bool, Action)] = &[
        (|k, _, _| k == Aborted, Action::Cancel),
        (|_, n, _| n.is_none(), Action::Stop),
        (|_, n, attempt| n.is_some_and(|max| attempt > max), Action::Limit),
        (|_, n, attempt| n.is_some_and(|max| attempt <= max), Action::Backoff),
    ];
    match ordered(ACTIONS, |(guard, _)| guard(kind, limit.map(|r| r.2), failed_attempt))
        .expect("complete retry policy").1 {
        Action::Cancel => Abort,
        Action::Stop => StopNoRetry,
        Action::Limit => Exhausted { max_attempts: limit.expect("bounded policy").3 },
        Action::Backoff => Retry {
            delay_secs: crate::retry_op::compute_backoff_delay_ms(
                failed_attempt, 2_000, crate::retry_op::DEFAULT_MAX_BACKOFF_MS, 20,
            ) / 1_000,
            max_attempts: limit.expect("bounded policy").3,
        },
    }
}

/// Pure consecutive tool-failure circuit breaker evaluator.
pub fn evaluate_tool_failure_breaker(
    turn_ended: bool,
    consecutive_failures: u8,
    last_failed_tool: Option<&str>,
) -> ToolFailureDecision {
    const TRIP: &[(bool, u8)] = &[(false, MAX_CONSECUTIVE_TOOL_FAILURES)];
    if select(TRIP, |&(ended, min)| turn_ended == ended && consecutive_failures >= min).is_some() {
        let tool_name = last_failed_tool.unwrap_or("tool");
        ToolFailureDecision::TripAndNudge {
            nudge_text: format!(
                "工具 {tool_name} 已连续失败 {MAX_CONSECUTIVE_TOOL_FAILURES} 次。请停止重复相同调用，立即更换排查思路，或调用 turn.end(outcome=\"failed\", ...) 报告阻塞原因交回责任人。"
            ),
        }
    } else {
        ToolFailureDecision::Continue
    }
}

/// Pure terminal failure escalation planner (single source of truth for `escalate_terminal_task_failure`).
pub fn evaluate_terminal_escalation(input: &TerminalEscalationInput<'_>) -> TerminalEscalationPlan {
    let purpose_policy = input
        .dispatch_purpose
        .map(super::dispatch_policy_op::lookup_dispatch_purpose_policy);
    let is_memory_agent = ConsoleAgentRole::from_agent_key(input.holder) == ConsoleAgentRole::Memory
        || purpose_policy.is_some_and(|p| p.is_memory_background);
    if is_memory_agent {
        return TerminalEscalationPlan {
            mode: TerminalEscalationMode::DeferMemoryClose,
            report_to_active_ceo: false,
            wake_live_parent: false,
            checkpoint_process_note: "记忆 Provider 不可用，已记录错误并放弃本轮（等待恢复或下次触发再执行）",
            parent_role_hint: None,
            parent_escalation_message: None,
        };
    }

    let report_to_active_ceo = !purpose_policy.is_some_and(|p| p.skip_error_ceo_report);
    let wake_live_parent = input.parent_task_id.is_some() && input.parent_is_live;
    let (parent_role_hint, parent_escalation_message) = if wake_live_parent {
        let role_hint = match input.subagent_role {
            Some(SubagentRole::Planner) => "Planner",
            Some(SubagentRole::Reviewer) => "Reviewer",
            Some(SubagentRole::Worker) => "Worker",
            Some(SubagentRole::Auditor) => "Auditor",
            None => "子任务",
        };
        let msg = format!(
            "[Provider 失败闭合上报 · {role_hint} 子任务 {}]\n{}\n\n\
             主/备 Provider 均未能完成该请求（框架已同步上报全局 CEO，严禁将此错误作为人类审批上报）。请立即按以下路径显式处置：\n\
             1) 关闭该失败子任务（task.close）；\n\
             2) 指定其他健康 providerId 重派，或若 {role_hint} 角色不可用则降级改派 Worker（规划/审查时设 writeScope=[]）替代；\n\
             3) 若子角色均不可用，由你直接接管完成，或等待全局 CEO 修复 Provider 后恢复。",
            input.task_id, input.err_summary
        );
        (Some(role_hint), Some(msg))
    } else {
        (None, None)
    };

    TerminalEscalationPlan {
        mode: TerminalEscalationMode::EscalateAndReturnOwnership,
        report_to_active_ceo,
        wake_live_parent,
        checkpoint_process_note: "主/备 Provider 均失败，已按闭合错误链终止并上报派发方",
        parent_role_hint,
        parent_escalation_message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_fsm_enforces_unknown_fail_closed_retry_policy_tool_breaker_and_escalation() {
        let unknown_ops = enabled_error_operations(ErrorHandlingState::Unknown);
        assert!(unknown_ops.iter().any(|o| o.op == ErrorOp::FailTerminal && o.enabled));
        assert!(unknown_ops.iter().any(|o| o.op == ErrorOp::Retry && !o.enabled));
        assert!(unknown_ops.iter().any(|o| o.op == ErrorOp::Failover && !o.enabled));

        assert_eq!(
            classify_error_kind("provider.stream_error", "Responses SSE stream read error: error decoding response body"),
            ErrorKind::StreamDecode
        );
        assert_eq!(
            classify_error_kind("", "未找到 Provider foo"),
            ErrorKind::NonRetryableConfig
        );
        assert_eq!(
            classify_error_kind("mystery.code", "unrecognized failure"),
            ErrorKind::Unknown
        );

        assert_eq!(
            evaluate_retry_policy(ErrorKind::NonRetryableConfig, 1, false, true),
            ErrorRetryDecision::StopNoRetry
        );
        assert_eq!(
            evaluate_retry_policy(ErrorKind::Client4xx, 1, false, true),
            ErrorRetryDecision::Retry { delay_secs: 2, max_attempts: 3 }
        );
        assert_eq!(
            evaluate_retry_policy(ErrorKind::Client4xx, 3, false, true),
            ErrorRetryDecision::Exhausted { max_attempts: 3 }
        );

        assert_eq!(
            evaluate_tool_failure_breaker(false, 2, Some("exec_command")),
            ToolFailureDecision::Continue
        );
        assert!(matches!(
            evaluate_tool_failure_breaker(false, 3, Some("exec_command")),
            ToolFailureDecision::TripAndNudge { .. }
        ));

        let mem_plan = evaluate_terminal_escalation(&TerminalEscalationInput {
            task_id: "t-mem",
            holder: "proj-1:memory",
            creator_id: None,
            dispatch_purpose: Some(ha_types::DispatchPurposeKind::MemoryAudit),
            subagent_role: None,
            parent_task_id: None,
            parent_is_live: false,
            err_summary: "timeout",
        });
        assert_eq!(mem_plan.mode, TerminalEscalationMode::DeferMemoryClose);
        assert!(!mem_plan.report_to_active_ceo);

        let sub_plan = evaluate_terminal_escalation(&TerminalEscalationInput {
            task_id: "t-sub",
            holder: "proj-1:implicit",
            creator_id: Some("proj-1:explicit"),
            dispatch_purpose: None,
            subagent_role: Some(SubagentRole::Planner),
            parent_task_id: Some("t-parent"),
            parent_is_live: true,
            err_summary: "502",
        });
        assert_eq!(sub_plan.mode, TerminalEscalationMode::EscalateAndReturnOwnership);
        assert!(sub_plan.report_to_active_ceo);
        assert!(sub_plan.wake_live_parent);
        assert_eq!(sub_plan.parent_role_hint, Some("Planner"));
    }
}
