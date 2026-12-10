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
use serde::{Deserialize, Serialize};

pub const MAX_CONSECUTIVE_TOOL_FAILURES: u8 = 3;
pub const DESIGN_MAX_RETRY_ATTEMPTS: usize = 10;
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
    let c = code.trim().to_ascii_lowercase();
    let m = message.trim();
    let ml = m.to_ascii_lowercase();
    if c == "task.aborted"
        || ml.contains("cancelled")
        || ml.contains("aborted")
        || m.contains("已取消")
        || m.contains("已由用户手动取消")
    {
        ErrorKind::Aborted
    } else if m.contains("未找到 Provider")
        || m.contains("已被停用")
        || m.contains("缺少 chatgpt_account_id")
        || m.contains("未配置有效 baseUrl")
    {
        ErrorKind::NonRetryableConfig
    } else if c == "provider.stream_error"
        || ml.contains("error decoding response body")
        || ml.contains("sse stream read error")
    {
        ErrorKind::StreamDecode
    } else if c == "provider.stream_idle_timeout" || ml.contains("stream idle timeout") {
        ErrorKind::StreamIdleTimeout
    } else if c == "provider.header_timeout" || ml.contains("header timeout") {
        ErrorKind::HeaderTimeout
    } else if c.contains("429") || ml.contains("rate limit") || ml.contains("too many requests") {
        ErrorKind::RateLimited
    } else if c == "provider.network" || ml.contains("connection refused") || ml.contains("dns") {
        ErrorKind::Network
    } else if c.starts_with("provider.5") || ml.contains("http 50") || ml.contains("bad gateway") {
        ErrorKind::Upstream5xx
    } else if c.starts_with("provider.4")
        || ml.contains("http 404")
        || ml.contains("404 not found")
        || ml.contains("http 400")
        || ml.contains("http 401")
        || ml.contains("http 403")
    {
        ErrorKind::Client4xx
    } else if c.starts_with("tool.") {
        ErrorKind::ToolFailure
    } else {
        ErrorKind::Unknown
    }
}

/// Single authoritative predicate determining whether an error `(code, message)` is a
/// provider/model-transport failure (as opposed to tool/contract/abort failure).
pub fn is_provider_error(code: &str, message: &str) -> bool {
    let c = code.trim();
    if c.starts_with("provider.") || c == "UPSTREAM_EMPTY_RESPONSE" || c == "agy.exec_failed" {
        return true;
    }
    matches!(
        classify_error_kind(c, message),
        ErrorKind::StreamDecode
            | ErrorKind::StreamIdleTimeout
            | ErrorKind::HeaderTimeout
            | ErrorKind::RateLimited
            | ErrorKind::Network
            | ErrorKind::Upstream5xx
            | ErrorKind::Client4xx
            | ErrorKind::NonRetryableConfig
    )
}

/// Unified backoff + retry limit evaluator (replaces standalone design retry helpers).
/// `failed_attempt` is 1-based (1 after first failure).
pub fn evaluate_retry_policy(
    kind: ErrorKind,
    failed_attempt: usize,
    used_failover: bool,
    is_design: bool,
) -> ErrorRetryDecision {
    match kind {
        ErrorKind::Aborted => ErrorRetryDecision::Abort,
        ErrorKind::NonRetryableConfig => ErrorRetryDecision::StopNoRetry,
        ErrorKind::Client4xx => {
            if is_design {
                if failed_attempt >= DESIGN_MAX_4XX_RETRY_ATTEMPTS {
                    ErrorRetryDecision::Exhausted {
                        max_attempts: DESIGN_MAX_4XX_RETRY_ATTEMPTS,
                    }
                } else {
                    ErrorRetryDecision::Retry {
                        delay_secs: compute_retry_backoff_secs(failed_attempt),
                        max_attempts: DESIGN_MAX_4XX_RETRY_ATTEMPTS,
                    }
                }
            } else {
                ErrorRetryDecision::StopNoRetry
            }
        }
        ErrorKind::StreamDecode
        | ErrorKind::StreamIdleTimeout
        | ErrorKind::HeaderTimeout
        | ErrorKind::RateLimited
        | ErrorKind::Network
        | ErrorKind::Upstream5xx
        | ErrorKind::ToolFailure
        | ErrorKind::Unknown => {
            let max_attempts = if is_design || used_failover {
                DESIGN_MAX_RETRY_ATTEMPTS
            } else {
                3
            };
            if failed_attempt >= max_attempts {
                ErrorRetryDecision::Exhausted { max_attempts }
            } else {
                ErrorRetryDecision::Retry {
                    delay_secs: compute_retry_backoff_secs(failed_attempt),
                    max_attempts,
                }
            }
        }
    }
}

fn compute_retry_backoff_secs(failed_attempt: usize) -> u64 {
    match failed_attempt {
        0 | 1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        _ => 30,
    }
}

/// Pure consecutive tool-failure circuit breaker evaluator.
pub fn evaluate_tool_failure_breaker(
    turn_ended: bool,
    consecutive_failures: u8,
    last_failed_tool: Option<&str>,
) -> ToolFailureDecision {
    if !turn_ended && consecutive_failures >= MAX_CONSECUTIVE_TOOL_FAILURES {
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
