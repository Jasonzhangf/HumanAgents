//! Pure Unified Error Handling Finite-State-Machine (ErrorFSM) Operator.
//!
//! Single source of truth for ALL runtime error handling across HTTP SSE, AGY CLI,
//! Design sessions, Tool execution, and Terminal Failure Escalation:
//! 1. `enabled_error_operations(state)` — isolated per-state allowed actions (fail-closed on `Unknown`)
//! 2. `classify_error_kind(code, message)` — deterministic error classification with explicit `Unknown`
//! 3. `evaluate_retry_policy(...)` — unified retry/backoff decision (replaces standalone design retry helpers)
//! 4. `evaluate_tool_failure_breaker(...)` — pure consecutive tool failure breaker
//! 5. `evaluate_terminal_escalation(...)` — pure terminal failure routing (Memory defer vs CEO/Parent escalation)

use super::table_engine::{declare_ontology_transitions, ontology_enabled_operations, TransitionRule};
use super::EnabledOp;
use ha_types::ConsoleAgentRole;
use serde::{Deserialize, Serialize};

pub const MAX_CONSECUTIVE_TOOL_FAILURES: u8 = 3;
pub const DESIGN_MAX_RETRY_ATTEMPTS: usize = crate::retry_op::MAX_TRANSIENT_RETRIES;
pub const DESIGN_MAX_4XX_RETRY_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
pub struct TerminalEscalationInput<'a> {
    pub task_id: &'a str,
    pub holder: &'a str,
    pub dispatch_purpose: Option<ha_types::DispatchPurposeKind>,
    pub parent_task_id: Option<&'a str>,
    pub parent_is_live: bool,
    pub err_summary: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEscalationMode {
    /// Memory Agent is strictly independent: write deferred-failure record and close cleanly
    /// without waking CEO, parent, or human.
    DeferMemoryClose,
    /// Standard business task/subagent: wake a live parent, or report ownerless failures to the
    /// Active CEO, then return execution ownership to creator (never synthesize human approval).
    EscalateAndReturnOwnership,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEscalationPlan {
    pub mode: TerminalEscalationMode,
    pub report_to_active_ceo: bool,
    pub wake_live_parent: bool,
    pub checkpoint_process_note: &'static str,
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

declare_ontology_transitions!(
    pub(crate) fn error_transitions("Turn", ERROR_TRANSITIONS: TransitionRule<ErrorHandlingState, ErrorOp>)
);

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
    ontology_enabled_operations(error_transitions(), state, ALL_ERROR_OPS, &(), error_deny_reason)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorFamilyMatchKind {
    ToolPrefix,
    StatusExact(u16),
    StatusRange(u16, u16),
    Any,
}

#[derive(Debug, Clone, Copy)]
struct ErrorFamilyRule {
    match_kind: ErrorFamilyMatchKind,
    error_kind: ErrorKind,
}

// @table:decisions object=ErrorFamily module=error_fsm_op
const ERROR_FAMILY_TABLE: &[ErrorFamilyRule] = &[
    ErrorFamilyRule { match_kind: ErrorFamilyMatchKind::ToolPrefix, error_kind: ErrorKind::ToolFailure },
    ErrorFamilyRule { match_kind: ErrorFamilyMatchKind::StatusExact(429), error_kind: ErrorKind::RateLimited },
    ErrorFamilyRule { match_kind: ErrorFamilyMatchKind::StatusRange(400, 499), error_kind: ErrorKind::Client4xx },
    ErrorFamilyRule { match_kind: ErrorFamilyMatchKind::StatusRange(500, 599), error_kind: ErrorKind::Upstream5xx },
    ErrorFamilyRule { match_kind: ErrorFamilyMatchKind::Any, error_kind: ErrorKind::Unknown },
];

/// Pure deterministic error classifier mapping any provider/runtime/design/tool error
/// into a canonical `ErrorKind`. Unrecognized codes/messages explicitly map to `ErrorKind::Unknown`.
pub fn classify_error_kind(code: &str, _message: &str) -> ErrorKind {
    use ErrorKind::*;
    let code = code.trim().to_ascii_lowercase();
    if code.is_empty() {
        return Unknown;
    }
    const CODES: &[(&str, ErrorKind)] = &[
        ("task.aborted", Aborted),
        ("provider.stream_aborted_empty", RateLimited),
        ("provider.stream_error", StreamDecode),
        ("provider.error", StreamDecode),
        ("provider.incomplete", StreamDecode),
        ("provider.parse", StreamDecode),
        ("provider.stream_idle_timeout", StreamIdleTimeout),
        ("provider.header_timeout", HeaderTimeout),
        ("provider.first_response_timeout", HeaderTimeout),
        ("provider.timeout", HeaderTimeout),
        ("provider.network", Network),
        ("provider.invalid_url", NonRetryableConfig),
        ("provider.encode", NonRetryableConfig),
        ("provider.resolve_failed", NonRetryableConfig),
        ("provider.design_pinned_unavailable", NonRetryableConfig),
        ("agy.non_retryable", NonRetryableConfig),
    ];
    let status = code.strip_prefix("provider.").and_then(|s| s.parse::<u16>().ok());
    appsdk_table_engine::find_rule(CODES, |(c, _)| *c == code)
        .expect("unique table rule")
        .map(|row| row.1)
        .unwrap_or_else(|| {
            let family = appsdk_table_engine::decide(
                ERROR_FAMILY_TABLE,
                appsdk_table_engine::Mode::Ordered,
                |row| match row.match_kind {
                    ErrorFamilyMatchKind::ToolPrefix => code.starts_with("tool."),
                    ErrorFamilyMatchKind::StatusExact(expected) => status == Some(expected),
                    ErrorFamilyMatchKind::StatusRange(start, end) => {
                        status.is_some_and(|value| (start..=end).contains(&value))
                    }
                    ErrorFamilyMatchKind::Any => true,
                },
                |row| Ok(*row),
            )
            .expect("ERROR_FAMILY_TABLE must be valid")
            .into_iter()
            .next()
            .expect("ERROR_FAMILY_TABLE must contain a default row");
            family.error_kind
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
    appsdk_table_engine::decide(&(PROVIDER).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let &(key, prefix) = *__r; code == key || (prefix && code.starts_with(key)) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpSendErrorClassRule {
    pub is_builder: bool,
    pub is_timeout: Option<bool>,
    pub code: &'static str,
    pub retryable: bool,
}

// @table:decisions object=HttpSendErrorClass module=error-handling
pub const HTTP_SEND_ERROR_CLASS_TABLE: &[HttpSendErrorClassRule] = &[
    HttpSendErrorClassRule {
        is_builder: true,
        is_timeout: None,
        code: "provider.invalid_url",
        retryable: false,
    },
    HttpSendErrorClassRule {
        is_builder: false,
        is_timeout: Some(true),
        code: "provider.header_timeout",
        retryable: true,
    },
    HttpSendErrorClassRule {
        is_builder: false,
        is_timeout: Some(false),
        code: "provider.network",
        retryable: true,
    },
];

/// Pure table-driven classification of reqwest send errors (`builder`, `timeout`, or `network`).
pub fn classify_http_send_error(is_builder: bool, is_timeout: bool) -> (&'static str, bool) {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(HTTP_SEND_ERROR_CLASS_TABLE, |r| {
        r.is_builder == is_builder && m(r.is_timeout, is_timeout)
    })
    .expect("HTTP_SEND_ERROR_CLASS_TABLE is mutually exclusive")
    .expect("HTTP_SEND_ERROR_CLASS_TABLE is total");
    (rule.code, rule.retryable)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HttpStatusRetryRule {
    retryable: bool,
    exact_status: Option<u16>,
    min_status: u16,
    max_status: u16,
}

// @table:decisions object=HttpStatusRetry module=error_fsm_op
const HTTP_STATUS_RETRY_TABLE: &[HttpStatusRetryRule] = &[
    HttpStatusRetryRule { retryable: true, exact_status: Some(429), min_status: 0, max_status: 0 },
    HttpStatusRetryRule { retryable: true, exact_status: None, min_status: 500, max_status: u16::MAX },
    HttpStatusRetryRule { retryable: false, exact_status: None, min_status: 0, max_status: 428 },
    HttpStatusRetryRule { retryable: false, exact_status: None, min_status: 430, max_status: 499 },
];

fn http_status_rule_matches(rule: &HttpStatusRetryRule, code: u16) -> bool {
    match rule.exact_status {
        Some(exact) => code == exact,
        None => (rule.min_status..=rule.max_status).contains(&code),
    }
}

pub fn classify_http_status_retryable(code: u16) -> bool {
    appsdk_table_engine::find_rule(HTTP_STATUS_RETRY_TABLE, |r| http_status_rule_matches(r, code))
        .expect("unambiguous HTTP status retry table")
        .expect("total HTTP status retry table")
        .retryable
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpErrorTextTemplate {
    StatusOnly,
    BodyPassthrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HttpErrorTextRule {
    body_empty: bool,
    template: HttpErrorTextTemplate,
}

// @table:decisions object=HttpErrorText module=error_fsm_op
const HTTP_ERROR_TEXT_TABLE: &[HttpErrorTextRule] = &[
    HttpErrorTextRule { body_empty: true, template: HttpErrorTextTemplate::StatusOnly },
    HttpErrorTextRule { body_empty: false, template: HttpErrorTextTemplate::BodyPassthrough },
];

pub fn format_http_status_error(protocol_label: &str, code: u16, body: &str) -> String {
    let rule = appsdk_table_engine::find_rule(HTTP_ERROR_TEXT_TABLE, |r| r.body_empty == body.is_empty())
        .expect("unambiguous HTTP error text table")
        .expect("total HTTP error text table");
    match rule.template {
        HttpErrorTextTemplate::StatusOnly => format!("{protocol_label} HTTP {code}"),
        HttpErrorTextTemplate::BodyPassthrough => body.to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ErrorRetryLimitRule {
    kind: ErrorKind,
    design_only: bool,
    allowed_retries: usize,
    reported_limit: usize,
}

// @table:decisions object=ErrorRetryLimit module=error_fsm_op
const ERROR_RETRY_LIMIT_TABLE: &[ErrorRetryLimitRule] = &[
    ErrorRetryLimitRule { kind: ErrorKind::Client4xx, design_only: true, allowed_retries: DESIGN_MAX_4XX_RETRY_ATTEMPTS - 1, reported_limit: DESIGN_MAX_4XX_RETRY_ATTEMPTS },
    ErrorRetryLimitRule { kind: ErrorKind::StreamDecode, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
    ErrorRetryLimitRule { kind: ErrorKind::StreamIdleTimeout, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
    ErrorRetryLimitRule { kind: ErrorKind::HeaderTimeout, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
    ErrorRetryLimitRule { kind: ErrorKind::RateLimited, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
    ErrorRetryLimitRule { kind: ErrorKind::Network, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
    ErrorRetryLimitRule { kind: ErrorKind::Upstream5xx, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
    ErrorRetryLimitRule { kind: ErrorKind::Unknown, design_only: false, allowed_retries: crate::retry_op::MAX_TRANSIENT_RETRIES, reported_limit: crate::retry_op::MAX_TRANSIENT_RETRIES },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryActionPredicate {
    KindIs(ErrorKind),
    NoLimit,
    ExceedsLimit,
    WithinLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryPolicyAction {
    Cancel,
    Stop,
    Limit,
    Backoff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RetryActionRule {
    predicate: RetryActionPredicate,
    action: RetryPolicyAction,
}

// @table:decisions object=RetryPolicyAction module=error_fsm_op
const ERROR_RETRY_ACTION_TABLE: &[RetryActionRule] = &[
    RetryActionRule { predicate: RetryActionPredicate::KindIs(ErrorKind::Aborted), action: RetryPolicyAction::Cancel },
    RetryActionRule { predicate: RetryActionPredicate::NoLimit, action: RetryPolicyAction::Stop },
    RetryActionRule { predicate: RetryActionPredicate::ExceedsLimit, action: RetryPolicyAction::Limit },
    RetryActionRule { predicate: RetryActionPredicate::WithinLimit, action: RetryPolicyAction::Backoff },
];

fn retry_action_matches(
    predicate: RetryActionPredicate,
    kind: ErrorKind,
    max_allowed: Option<usize>,
    failed_attempt: usize,
) -> bool {
    match predicate {
        RetryActionPredicate::KindIs(expected) => kind == expected,
        RetryActionPredicate::NoLimit => max_allowed.is_none(),
        RetryActionPredicate::ExceedsLimit => {
            max_allowed.is_some_and(|max| failed_attempt > max)
        }
        RetryActionPredicate::WithinLimit => {
            max_allowed.is_some_and(|max| failed_attempt <= max)
        }
    }
}

/// `failed_attempt` is one-based. A retry after failure ten is request eleven.
/// Design's explicit 4xx allowance counts attempts, not retries.
pub fn evaluate_retry_policy(
    kind: ErrorKind,
    failed_attempt: usize,
    _used_failover: bool,
    is_design: bool,
) -> ErrorRetryDecision {
    use ErrorRetryDecision::*;
    let limit = appsdk_table_engine::find_rule(ERROR_RETRY_LIMIT_TABLE, |r| {
        r.kind == kind && (!r.design_only || is_design)
    })
    .expect("unique table rule");
    let action = appsdk_table_engine::decide(
        &ERROR_RETRY_ACTION_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| retry_action_matches(__r.predicate, kind, limit.map(|r| r.allowed_retries), failed_attempt),
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .expect("complete retry policy")
    .action;
    match action {
        RetryPolicyAction::Cancel => Abort,
        RetryPolicyAction::Stop => StopNoRetry,
        RetryPolicyAction::Limit => Exhausted { max_attempts: limit.expect("bounded policy").reported_limit },
        RetryPolicyAction::Backoff => Retry {
            delay_secs: crate::retry_op::compute_backoff_delay_ms(
                failed_attempt, 2_000, crate::retry_op::DEFAULT_MAX_BACKOFF_MS, 20,
            ) / 1_000,
            max_attempts: limit.expect("bounded policy").reported_limit,
        },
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
            parent_escalation_message: None,
        };
    }

    let report_to_active_ceo = !input.parent_is_live
        && !purpose_policy.is_some_and(|p| p.skip_error_ceo_report);
    let wake_live_parent = input.parent_task_id.is_some() && input.parent_is_live;
    let parent_escalation_message = if wake_live_parent {
        let parent_task_id = input.parent_task_id.expect("live parent has a task id");
        Some(format!(
            "Provider request for task {} failed: {}. Parent task {} retains recovery responsibility; no follow-up action is selected by the framework.",
            input.task_id, input.err_summary, parent_task_id
        ))
    } else {
        None
    };

    TerminalEscalationPlan {
        mode: TerminalEscalationMode::EscalateAndReturnOwnership,
        report_to_active_ceo,
        wake_live_parent,
        checkpoint_process_note: "Provider 请求在当前重试预算后失败，恢复责任已保留",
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
            classify_error_kind(
                "provider.stream_aborted_empty",
                "SSE stream read error: upstream closed empty chunked stream before first byte"
            ),
            ErrorKind::RateLimited
        );
        assert_eq!(
            classify_error_kind("", "未找到 Provider foo"),
            ErrorKind::Unknown
        );
        assert_eq!(
            classify_error_kind("provider.resolve_failed", "未找到 Provider foo"),
            ErrorKind::NonRetryableConfig
        );
        assert_eq!(
            classify_error_kind("mystery.code", "unrecognized failure"),
            ErrorKind::Unknown
        );
        assert_eq!(
            classify_error_kind("provider.first_response_timeout", "timed out"),
            ErrorKind::HeaderTimeout
        );
        assert_eq!(
            classify_error_kind("provider.timeout", "gateway timeout"),
            ErrorKind::HeaderTimeout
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

        let mem_plan = evaluate_terminal_escalation(&TerminalEscalationInput {
            task_id: "t-mem",
            holder: "proj-1:memory",
            dispatch_purpose: Some(ha_types::DispatchPurposeKind::MemoryAudit),
            parent_task_id: None,
            parent_is_live: false,
            err_summary: "timeout",
        });
        assert_eq!(mem_plan.mode, TerminalEscalationMode::DeferMemoryClose);
        assert!(!mem_plan.report_to_active_ceo);

        let sub_plan = evaluate_terminal_escalation(&TerminalEscalationInput {
            task_id: "t-sub",
            holder: "proj-1:implicit",
            dispatch_purpose: None,
            parent_task_id: Some("t-parent"),
            parent_is_live: true,
            err_summary: "502",
        });
        assert_eq!(sub_plan.mode, TerminalEscalationMode::EscalateAndReturnOwnership);
        assert!(!sub_plan.report_to_active_ceo);
        assert!(sub_plan.wake_live_parent);
        let parent_notice = sub_plan.parent_escalation_message.unwrap();
        assert!(parent_notice.contains("task t-sub"));
        assert!(parent_notice.contains("Parent task t-parent"));
        assert!(!parent_notice.contains("task.close"));
        assert!(!parent_notice.contains("ask.user"));
        assert!(!parent_notice.contains("writeScope"));

        assert_eq!(classify_http_send_error(true, false), ("provider.invalid_url", false));
        assert_eq!(classify_http_send_error(true, true), ("provider.invalid_url", false));
        assert_eq!(classify_http_send_error(false, true), ("provider.header_timeout", true));
        assert_eq!(classify_http_send_error(false, false), ("provider.network", true));
        for (code, expected) in [
            (200, false),
            (400, false),
            (401, false),
            (404, false),
            (429, true),
            (500, true),
            (502, true),
            (503, true),
        ] {
            assert_eq!(classify_http_status_retryable(code), expected, "status {code}");
        }
        assert_eq!(format_http_status_error("OpenAI Chat", 502, ""), "OpenAI Chat HTTP 502");
        assert_eq!(format_http_status_error("OpenAI Chat", 429, "rate limited"), "rate limited");
        assert_eq!(classify_error_kind("provider.invalid_url", "builder error for url (agy://native)"), ErrorKind::NonRetryableConfig);
        assert_eq!(classify_error_kind("provider.encode", "encode failed"), ErrorKind::NonRetryableConfig);
        assert_eq!(evaluate_retry_policy(ErrorKind::NonRetryableConfig, 1, false, false), ErrorRetryDecision::StopNoRetry);
    }
}
