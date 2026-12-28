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
use ha_types::{ConsoleAgentRole, ErrorRecoveryClass};
use pipeline_runtime::operators::lut;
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

// @table:decisions object=ErrorFamily module=error_fsm_op
const ERROR_FAMILY_TABLE: &[(ErrorFamilyMatchKind, ErrorKind)] = &[
    (ErrorFamilyMatchKind::ToolPrefix, ErrorKind::ToolFailure),
    (ErrorFamilyMatchKind::StatusExact(429), ErrorKind::RateLimited),
    (ErrorFamilyMatchKind::StatusRange(400, 499), ErrorKind::Client4xx),
    (ErrorFamilyMatchKind::StatusRange(500, 599), ErrorKind::Upstream5xx),
    (ErrorFamilyMatchKind::Any, ErrorKind::Unknown),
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
    lut::lookup_value(CODES, &code.as_str())
        .expect("unique table rule")
        .unwrap_or_else(|| {
            let family = appsdk_table_engine::decide(
                ERROR_FAMILY_TABLE,
                appsdk_table_engine::Mode::Ordered,
                |(match_kind, _)| match match_kind {
                    ErrorFamilyMatchKind::ToolPrefix => code.starts_with("tool."),
                    ErrorFamilyMatchKind::StatusExact(expected) => status == Some(*expected),
                    ErrorFamilyMatchKind::StatusRange(start, end) => {
                        status.is_some_and(|value| (*start..=*end).contains(&value))
                    }
                    ErrorFamilyMatchKind::Any => true,
                },
                |row| Ok(*row),
            )
            .expect("ERROR_FAMILY_TABLE must be valid")
            .into_iter()
            .next()
            .expect("ERROR_FAMILY_TABLE must contain a default row");
            family.1
        })
}

/// Pure table-driven error recovery classification rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorRecoveryMatch {
    CodeExact(&'static str),
    CodeContains(&'static str),
    MsgContains(&'static str),
    MsgWord(&'static str),
    ErrorKindIs(ErrorKind),
    IsRetryable,
    Any,
}

// @table:decisions object=ErrorRecoveryClass module=error_fsm_op
pub const ERROR_RECOVERY_CLASS_TABLE: &[(ErrorRecoveryMatch, ErrorRecoveryClass)] = &[
    // 1. User decision required (precedes generic auth/provider rules)
    (ErrorRecoveryMatch::CodeExact("approval_rejected"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::CodeContains("approval.rejected"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::CodeContains("permission_required"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::CodeContains("permission_denied"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::CodeContains("missing_credential"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::MsgContains("missing credential"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::MsgContains("approval rejected"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::MsgContains("permission required"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::MsgContains("审批被明确拒绝"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::MsgContains("缺少凭据"), ErrorRecoveryClass::RequiresUserDecision),
    (ErrorRecoveryMatch::MsgContains("需要权限"), ErrorRecoveryClass::RequiresUserDecision),
    // 2. Terminal logic / safety breakers
    (ErrorRecoveryMatch::CodeContains("dependency_failed"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::MsgContains("上游依赖任务已失败或停止"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("anti_spin"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("anti-spin"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("circuit_breaker"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("poison_pill"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("quarantined"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("invalid_contract"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("missing_exit_contract"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::CodeContains("checkpoint.write_failed"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::MsgContains("anti-spin"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::MsgContains("anti_spin"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::MsgContains("circuit breaker"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::MsgContains("poison pill"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::MsgContains("invalid contract"), ErrorRecoveryClass::TerminalLogic),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::Aborted), ErrorRecoveryClass::TerminalLogic),
    // 3. Provider non-retryable / auth / quota / model unavailable -> switch provider
    (ErrorRecoveryMatch::CodeExact("agy.non_retryable"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.resolve_failed"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.design_pinned_unavailable"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.policy_error"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.invalid_url"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.encode"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.401"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.402"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.403"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::CodeExact("provider.404"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::NonRetryableConfig), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("non-retryable"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("non_retryable"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("insufficient_quota"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("quota"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("billing"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("model unavailable"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("model_not_found"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("model not found"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("unauthorized"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("invalid api key"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("authentication"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::MsgContains("auth failed"), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::Client4xx), ErrorRecoveryClass::RecoverableWithProviderSwitch),
    // 4. Transient infra / network / timeout / stream EOF / 5xx / 429 / restart / conn refused
    (ErrorRecoveryMatch::CodeExact("upstream_empty_response"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::CodeExact("agy.transient"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::CodeExact("agy.exec_failed"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::Network), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::HeaderTimeout), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::StreamIdleTimeout), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::StreamDecode), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::RateLimited), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::ErrorKindIs(ErrorKind::Upstream5xx), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("connection refused"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("connection reset"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("broken pipe"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("unexpected eof"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("stream eof"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgWord("eof"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("timed out"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("timeout"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("network"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("restart"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgContains("rate limit"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgWord("429"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgWord("500"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgWord("502"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgWord("503"), ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::MsgWord("504"), ErrorRecoveryClass::RecoverableInfra),
    // 5. Fallback by retryable flag, then conservative TerminalLogic
    (ErrorRecoveryMatch::IsRetryable, ErrorRecoveryClass::RecoverableInfra),
    (ErrorRecoveryMatch::Any, ErrorRecoveryClass::TerminalLogic),
];

fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == needle)
}

fn recovery_rule_matches(
    matcher: ErrorRecoveryMatch,
    code: &str,
    msg: &str,
    kind: ErrorKind,
    retryable: bool,
) -> bool {
    match matcher {
        ErrorRecoveryMatch::CodeExact(expected) => code == expected,
        ErrorRecoveryMatch::CodeContains(part) => code.contains(part),
        ErrorRecoveryMatch::MsgContains(part) => msg.contains(part),
        ErrorRecoveryMatch::MsgWord(word) => contains_ascii_word(msg, word),
        ErrorRecoveryMatch::ErrorKindIs(expected) => kind == expected,
        ErrorRecoveryMatch::IsRetryable => retryable,
        ErrorRecoveryMatch::Any => true,
    }
}

/// Pure table-driven classifier mapping `(code, message, retryable)` to structured `ErrorRecoveryClass`.
pub fn classify_error_recovery_class(
    code: &str,
    message: &str,
    retryable: bool,
) -> ErrorRecoveryClass {
    let kind = classify_error_kind(code, message);
    let norm_code = code.trim().to_ascii_lowercase();
    let norm_msg = message.trim().to_ascii_lowercase();
    appsdk_table_engine::decide(
        ERROR_RECOVERY_CLASS_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |(matcher, _)| recovery_rule_matches(*matcher, &norm_code, &norm_msg, kind, retryable),
        |rule| Ok(*rule),
    )
    .expect("ERROR_RECOVERY_CLASS_TABLE must be valid")
    .into_iter()
    .next()
    .expect("ERROR_RECOVERY_CLASS_TABLE must contain a default row")
    .1
}

pub const MAX_AUTO_RECOVERY_WAVES: u32 = 3;

// @table:decisions object=AutoRecoveryWaveCooldown module=error_fsm_op
pub const AUTO_RECOVERY_WAVE_COOLDOWN_SECS: &[(u32, u64)] = &[
    (0, 0),
    (1, 60),
    (2, 180),
    (3, 600),
];

pub fn auto_recovery_cooldown_secs(completed_waves: u32) -> u64 {
    let clamped = completed_waves.min(MAX_AUTO_RECOVERY_WAVES);
    lut::lookup_value(AUTO_RECOVERY_WAVE_COOLDOWN_SECS, &clamped)
        .expect("unique AUTO_RECOVERY_WAVE_COOLDOWN_SECS")
        .unwrap_or(600)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoRecoveryAdmissionFacts {
    pub is_archived: bool,
    pub is_failed_status: bool,
    pub is_recoverable_class: bool,
    pub is_paused_or_frozen: bool,
    pub is_internal_isolated_role: bool,
    pub project_provider_available: bool,
    pub within_wave_budget: bool,
    pub cooldown_elapsed: bool,
    pub is_child: bool,
    pub parent_proved_healthy: bool,
    pub branch_epoch_matches: bool,
    pub peer_proved_healthy: bool,
    pub parent_is_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoRecoveryDecision {
    AdmitRootRecovery,
    AdmitChildCascadeRecovery,
    AdmitPeerCascadeRecovery,
    DeferWaitingProvider,
    DeferCooldown,
    DenyNotEligible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoRecoveryAdmissionRule {
    /// Field order matches `AutoRecoveryAdmissionFacts`:
    /// [is_archived, is_failed_status, is_recoverable_class, is_paused_or_frozen,
    ///  is_internal_isolated_role, project_provider_available, within_wave_budget,
    ///  cooldown_elapsed, is_child, parent_proved_healthy, branch_epoch_matches,
    ///  peer_proved_healthy, parent_is_failed]
    pub guard: [Option<bool>; 13],
    pub decision: AutoRecoveryDecision,
    pub reason_code: &'static str,
}

// @table:decisions object=AutoRecoveryAdmission module=error_fsm_op
pub const AUTO_RECOVERY_ADMISSION_TABLE: &[AutoRecoveryAdmissionRule] = &[
    AutoRecoveryAdmissionRule {
        guard: [Some(true), None, None, None, None, None, None, None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "archived",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, Some(false), None, None, None, None, None, None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "not_failed",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, Some(false), None, None, None, None, None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "not_recoverable_class",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, Some(true), None, None, None, None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "paused_or_frozen",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, Some(true), None, None, None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "internal_isolated_role",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, None, None, None, None, Some(true), None, Some(false), None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "branch_epoch_mismatch",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, None, None, Some(false), None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "wave_budget_exhausted",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, None, None, None, None, Some(true), Some(false), None, None, Some(true)],
        decision: AutoRecoveryDecision::DeferWaitingProvider,
        reason_code: "waiting_failed_parent_top_down",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, None, None, None, None, Some(true), Some(false), None, Some(false), None],
        decision: AutoRecoveryDecision::DeferWaitingProvider,
        reason_code: "waiting_parent_healthy",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, None, Some(false), None, None, None, None, None, None, None],
        decision: AutoRecoveryDecision::DeferWaitingProvider,
        reason_code: "waiting_project_provider",
    },
    AutoRecoveryAdmissionRule {
        guard: [None, None, None, None, None, None, None, Some(false), None, None, None, None, None],
        decision: AutoRecoveryDecision::DeferCooldown,
        reason_code: "cooldown_pending",
    },
    AutoRecoveryAdmissionRule {
        guard: [Some(false), Some(true), Some(true), Some(false), Some(false), Some(true), Some(true), Some(true), Some(false), None, None, None, None],
        decision: AutoRecoveryDecision::AdmitRootRecovery,
        reason_code: "admit_root",
    },
    AutoRecoveryAdmissionRule {
        guard: [Some(false), Some(true), Some(true), Some(false), Some(false), Some(true), Some(true), Some(true), Some(true), Some(true), Some(true), None, None],
        decision: AutoRecoveryDecision::AdmitChildCascadeRecovery,
        reason_code: "admit_child_cascade",
    },
    AutoRecoveryAdmissionRule {
        guard: [Some(false), Some(true), Some(true), Some(false), Some(false), Some(true), Some(true), Some(true), Some(true), Some(false), Some(true), Some(true), Some(false)],
        decision: AutoRecoveryDecision::AdmitPeerCascadeRecovery,
        reason_code: "admit_peer_cascade",
    },
    AutoRecoveryAdmissionRule {
        guard: [None; 13],
        decision: AutoRecoveryDecision::DenyNotEligible,
        reason_code: "default_deny",
    },
];

pub fn evaluate_auto_recovery_admission(facts: AutoRecoveryAdmissionFacts) -> AutoRecoveryDecision {
    let fields = [
        facts.is_archived,
        facts.is_failed_status,
        facts.is_recoverable_class,
        facts.is_paused_or_frozen,
        facts.is_internal_isolated_role,
        facts.project_provider_available,
        facts.within_wave_budget,
        facts.cooldown_elapsed,
        facts.is_child,
        facts.parent_proved_healthy,
        facts.branch_epoch_matches,
        facts.peer_proved_healthy,
        facts.parent_is_failed,
    ];
    appsdk_table_engine::decide(
        AUTO_RECOVERY_ADMISSION_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |rule| {
            rule.guard
                .iter()
                .zip(fields.iter())
                .all(|(expected, actual)| expected.is_none_or(|e| e == *actual))
        },
        |rule| Ok(rule.decision),
    )
    .expect("AUTO_RECOVERY_ADMISSION_TABLE must be valid")
    .into_iter()
    .next()
    .expect("AUTO_RECOVERY_ADMISSION_TABLE must contain a default row")
}

pub fn format_root_auto_recovery_prompt(
    task_title: &str,
    err_summary: &str,
    recovery_class: ErrorRecoveryClass,
    child_status_lines: &[String],
) -> String {
    let pres = lookup_error_recovery_presentation(recovery_class);
    let mut lines = vec![
        "【系统自动恢复通知】项目已有可用 Provider，本主任务已从先前失败中自动恢复执行。".to_string(),
        format!("- 任务：{task_title}"),
        format!("- 上次失败摘要：{err_summary}"),
        format!("- 恢复分类：{}（{}）", pres.label_zh, recovery_class.as_str()),
        "- 直接子任务当前状态：".to_string(),
    ];
    if child_status_lines.is_empty() {
        lines.push("  （无直接子任务）".to_string());
    } else {
        for line in child_status_lines {
            lines.push(format!("  - {line}"));
        }
    }
    lines.push(
        "请先核查当前工作区状态、已完成产物及上述子任务状态，确认断点与依赖是否仍有效后再继续推进；切勿盲目重复已完成步骤。对依赖失败（dependency_failed）或人工停止的子任务，请由主任务评估是否重新派发或收口。".to_string(),
    );
    lines.join("\n")
}

pub fn format_child_auto_recovery_prompt(
    task_title: &str,
    parent_task_id: &str,
    err_summary: &str,
    recovery_class: ErrorRecoveryClass,
) -> String {
    let pres = lookup_error_recovery_presentation(recovery_class);
    [
        format!("【子任务自动重试通知】主任务（{parent_task_id}）已恢复正常推理，框架已自动重试本子任务。"),
        format!("- 子任务：{task_title}"),
        format!("- 上次失败摘要：{err_summary}"),
        format!("- 恢复分类：{}（{}）", pres.label_zh, recovery_class.as_str()),
        "请先核查当前工作区与断点产物状态，从中断处继续执行并避免重复已完成工作；完成后将结果回传主任务。".to_string(),
    ]
    .join("\n")
}

pub fn format_peer_auto_recovery_prompt(
    task_title: &str,
    peer_task_id: &str,
    parent_task_id: &str,
    err_summary: &str,
    recovery_class: ErrorRecoveryClass,
) -> String {
    let pres = lookup_error_recovery_presentation(recovery_class);
    [
        format!(
            "【同级任务健康触发自动重试】同父任务（{parent_task_id}）下的同级任务（{peer_task_id}）已恢复正常推理，证明项目 Provider 可用，框架已自动重试本子任务。"
        ),
        format!("- 子任务：{task_title}"),
        format!("- 上次失败摘要：{err_summary}"),
        format!("- 恢复分类：{}（{}）", pres.label_zh, recovery_class.as_str()),
        "请先核查当前工作区与断点产物状态，从中断处继续执行并避免重复已完成工作；完成后将结果回传主任务。".to_string(),
    ]
    .join("\n")
}

pub const MAX_MANAGER_SUPERVISION_STALL_WAVES: u32 = 2;
pub const MANAGER_SUPERVISION_RETRY_THRESHOLD: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagerSupervisionTrigger {
    ChildStalled,
    ChildRepeatedRetry,
    ChildUnresolvedFailed,
}

// @table:protocols object=ManagerSupervisionTriggerMeta module=error_fsm_op
pub const MANAGER_SUPERVISION_TRIGGER_META_TABLE: &[(ManagerSupervisionTrigger, (&str, &str))] = &[
    (ManagerSupervisionTrigger::ChildStalled, ("stalled", "长时间无进展/卡滞")),
    (ManagerSupervisionTrigger::ChildRepeatedRetry, ("repeated_retry", "连续重试异常")),
    (ManagerSupervisionTrigger::ChildUnresolvedFailed, ("unresolved_failed", "未收口失败")),
];

impl ManagerSupervisionTrigger {
    pub fn as_str(self) -> &'static str {
        lut::lookup_value(MANAGER_SUPERVISION_TRIGGER_META_TABLE, &self)
            .expect("unique MANAGER_SUPERVISION_TRIGGER_META_TABLE")
            .expect("exhaustive MANAGER_SUPERVISION_TRIGGER_META_TABLE")
            .0
    }

    pub fn label_zh(self) -> &'static str {
        lut::lookup_value(MANAGER_SUPERVISION_TRIGGER_META_TABLE, &self)
            .expect("unique MANAGER_SUPERVISION_TRIGGER_META_TABLE")
            .expect("exhaustive MANAGER_SUPERVISION_TRIGGER_META_TABLE")
            .1
    }
}

// @table:decisions object=ManagerSupervisionCooldown module=error_fsm_op
pub const MANAGER_SUPERVISION_COOLDOWN_TABLE: &[(u32, u64)] = &[
    (0, 0),
    (1, 300),
    (2, 600),
];

pub fn manager_supervision_cooldown_secs(completed_waves: u32) -> u64 {
    let clamped = completed_waves.min(MAX_MANAGER_SUPERVISION_STALL_WAVES);
    lut::lookup_value(MANAGER_SUPERVISION_COOLDOWN_TABLE, &clamped)
        .expect("unique MANAGER_SUPERVISION_COOLDOWN_TABLE")
        .unwrap_or(600)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerSupervisionFacts {
    pub parent_is_waiting: bool,
    pub parent_is_running: bool,
    pub parent_is_human_waiting: bool,
    pub parent_is_paused_or_archived: bool,
    pub parent_is_internal_isolated: bool,
    pub child_is_paused_or_archived: bool,
    pub branch_epoch_matches: bool,
    pub within_wave_budget: bool,
    pub cooldown_elapsed: bool,
    pub already_notified_for_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagerSupervisionDecision {
    DenyNotEligible,
    DeferCooldown,
    WakeWaitingManager,
    DeliverToRunningManager,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerSupervisionAdmissionRule {
    /// Field order matches `ManagerSupervisionFacts`:
    /// [parent_is_waiting, parent_is_running, parent_is_human_waiting,
    ///  parent_is_paused_or_archived, parent_is_internal_isolated,
    ///  child_is_paused_or_archived, branch_epoch_matches, within_wave_budget,
    ///  cooldown_elapsed, already_notified_for_key]
    pub guard: [Option<bool>; 10],
    pub decision: ManagerSupervisionDecision,
    pub reason_code: &'static str,
}

// @table:decisions object=ManagerSupervisionAdmission module=error_fsm_op
pub const MANAGER_SUPERVISION_ADMISSION_TABLE: &[ManagerSupervisionAdmissionRule] = &[
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, Some(true), None, None, None, None, None, None],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "parent_paused_or_archived",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, Some(true), None, None, None, None, None, None, None],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "parent_human_waiting",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, None, Some(true), None, None, None, None, None],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "parent_internal_isolated",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, None, None, Some(true), None, None, None, None],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "child_paused_or_archived",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, None, None, None, Some(false), None, None, None],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "branch_epoch_mismatch",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, None, None, None, None, None, None, Some(true)],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "already_notified",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, None, None, None, None, Some(false), None, None],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "wave_budget_exhausted",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None, None, None, None, None, None, None, None, Some(false), None],
        decision: ManagerSupervisionDecision::DeferCooldown,
        reason_code: "cooldown_pending",
    },
    ManagerSupervisionAdmissionRule {
        guard: [Some(true), None, Some(false), Some(false), Some(false), Some(false), Some(true), Some(true), Some(true), Some(false)],
        decision: ManagerSupervisionDecision::WakeWaitingManager,
        reason_code: "wake_waiting_manager",
    },
    ManagerSupervisionAdmissionRule {
        guard: [Some(false), Some(true), Some(false), Some(false), Some(false), Some(false), Some(true), Some(true), Some(true), Some(false)],
        decision: ManagerSupervisionDecision::DeliverToRunningManager,
        reason_code: "deliver_running_manager",
    },
    ManagerSupervisionAdmissionRule {
        guard: [None; 10],
        decision: ManagerSupervisionDecision::DenyNotEligible,
        reason_code: "default_deny",
    },
];

pub fn evaluate_manager_supervision_admission(
    facts: ManagerSupervisionFacts,
) -> ManagerSupervisionDecision {
    let fields = [
        facts.parent_is_waiting,
        facts.parent_is_running,
        facts.parent_is_human_waiting,
        facts.parent_is_paused_or_archived,
        facts.parent_is_internal_isolated,
        facts.child_is_paused_or_archived,
        facts.branch_epoch_matches,
        facts.within_wave_budget,
        facts.cooldown_elapsed,
        facts.already_notified_for_key,
    ];
    appsdk_table_engine::decide(
        MANAGER_SUPERVISION_ADMISSION_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |rule| {
            rule.guard
                .iter()
                .zip(fields.iter())
                .all(|(expected, actual)| expected.is_none_or(|e| e == *actual))
        },
        |rule| Ok(rule.decision),
    )
    .expect("MANAGER_SUPERVISION_ADMISSION_TABLE must be valid")
    .into_iter()
    .next()
    .expect("MANAGER_SUPERVISION_ADMISSION_TABLE must contain a default row")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerSupervisionChildReport {
    pub task_id: String,
    pub title: String,
    pub trigger: ManagerSupervisionTrigger,
    pub status_label: String,
    pub detail: String,
    pub recovery_class: Option<ErrorRecoveryClass>,
    pub journal_tail_hint: Option<String>,
}

pub fn format_manager_supervision_prompt(
    parent_title: &str,
    items: &[ManagerSupervisionChildReport],
) -> String {
    let mut lines = vec![
        format!("【Manager 主动异常巡检通知】主任务「{parent_title}」下检测到以下子任务异常，请立即排查并主动处置："),
    ];
    for item in items {
        let rc_suffix = item
            .recovery_class
            .map(|rc| format!(" | 分类={}", rc.as_str()))
            .unwrap_or_default();
        let tail_suffix = item
            .journal_tail_hint
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!(" | 最近轨迹={s}"))
            .unwrap_or_default();
        lines.push(format!(
            "- {}（`{}`）[{}/{}]: {}{}{}",
            item.title,
            item.task_id,
            item.trigger.label_zh(),
            item.status_label,
            item.detail,
            rc_suffix,
            tail_suffix,
        ));
    }
    lines.push(String::new());
    lines.push("请按以下步骤主动检查并处置（不要静默挂起等待）：".to_string());
    lines.push("1. 排查根因：调用 `checkpoint.op(action=\"trace\", taskId=\"<子任务ID>\")` 或 `checkpoint.op(action=\"read\", taskId=\"<子任务ID>\")` 查看卡滞点、报错与已完成产物。".to_string());
    lines.push("2. 重试恢复：若是可恢复故障或瞬时超时，调用 `task.op(action=\"reopen\", taskId=\"<子任务ID>\")` 或 `task.op(action=\"resume\", taskId=\"<子任务ID>\")` 原地续跑。".to_string());
    lines.push("3. 唤醒纠偏：若是活跃子任务卡滞或连续重试，调用 `swarm.send(targetTaskId=\"<子任务ID>\", message=\"...\", deliveryMode=\"steer\")` 唤醒并调整方向。".to_string());
    lines.push("4. 关闭替换：若已确认僵死或不可恢复，调用 `swarm.stop(taskId=\"<子任务ID>\", reason=\"...\")` 与 `task.op(action=\"close\", taskId=\"<子任务ID>\", outcome=\"failed\"|\"stopped\", summary=\"...\")` 收口，并按需重新派发或向上汇报。".to_string());
    lines.join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorRecoveryPresentation {
    pub label_zh: &'static str,
    pub instruction_zh: &'static str,
}

// @table:protocols object=ErrorRecoveryPresentation module=error_fsm_op
pub const ERROR_RECOVERY_PRESENTATION_TABLE: &[(ErrorRecoveryClass, ErrorRecoveryPresentation)] = &[
    (
        ErrorRecoveryClass::RecoverableInfra,
        ErrorRecoveryPresentation {
            label_zh: "基础设施可重试",
            instruction_zh: "可点击「恢复继续」或发送「继续」从断点续跑，若持续失败可切换模型重试。",
        },
    ),
    (
        ErrorRecoveryClass::RecoverableWithProviderSwitch,
        ErrorRecoveryPresentation {
            label_zh: "需切换模型/供应商重试",
            instruction_zh: "请切换其他可用 Provider 或模型后，点击「恢复继续」或发送「继续」重试。",
        },
    ),
    (
        ErrorRecoveryClass::RequiresUserDecision,
        ErrorRecoveryPresentation {
            label_zh: "需用户决策",
            instruction_zh: "请先补齐凭据或处理审批/权限决策，再点击「恢复继续」或发送「继续」。",
        },
    ),
    (
        ErrorRecoveryClass::TerminalLogic,
        ErrorRecoveryPresentation {
            label_zh: "终态逻辑终止",
            instruction_zh: "请检查错误原因与任务契约，调整指令后再点击「恢复继续」或重新发起。",
        },
    ),
];

pub fn lookup_error_recovery_presentation(
    recovery_class: ErrorRecoveryClass,
) -> ErrorRecoveryPresentation {
    lut::lookup_value(ERROR_RECOVERY_PRESENTATION_TABLE, &recovery_class)
        .expect("unique ERROR_RECOVERY_PRESENTATION_TABLE")
        .expect("exhaustive ERROR_RECOVERY_PRESENTATION_TABLE")
}

/// Shared structured failure notice formatter used by both `provider_router` and `finalize`
/// so user-facing sessions receive one consistent, deduplicated failure accounting message.
pub fn format_user_facing_failure_notice(
    task_title: &str,
    err_summary: &str,
    code: Option<&str>,
    provider_id: Option<&str>,
    model: Option<&str>,
    recovery_class: ErrorRecoveryClass,
) -> String {
    let pres = lookup_error_recovery_presentation(recovery_class);
    let mut lines = vec![format!(
        "【任务失败交代】任务「{task_title}」因异常停止：{err_summary}"
    )];
    if let Some(c) = code.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("- 错误码：{c}"));
    }
    let clean_provider = provider_id.map(str::trim).filter(|s| !s.is_empty());
    let clean_model = model.map(str::trim).filter(|s| !s.is_empty());
    match (clean_provider, clean_model) {
        (Some(p), Some(m)) => lines.push(format!("- 模型 / Provider：{p} / {m}")),
        (Some(p), None) => lines.push(format!("- Provider：{p}")),
        (None, Some(m)) => lines.push(format!("- 模型：{m}")),
        (None, None) => {}
    }
    lines.push(format!(
        "- 恢复分类：{}（{}）",
        pres.label_zh,
        recovery_class.as_str()
    ));
    lines.push(format!("- 恢复建议：{}", pres.instruction_zh));
    lines.join("\n")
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

// @table:decisions object=HttpErrorText module=error_fsm_op
const HTTP_ERROR_TEXT_TABLE: &[(bool, HttpErrorTextTemplate)] = &[
    (true, HttpErrorTextTemplate::StatusOnly),
    (false, HttpErrorTextTemplate::BodyPassthrough),
];

pub fn format_http_status_error(protocol_label: &str, code: u16, body: &str) -> String {
    let template = pipeline_runtime::lut::lookup_value(HTTP_ERROR_TEXT_TABLE, &body.is_empty())
        .expect("unambiguous HTTP error text table")
        .expect("total HTTP error text table");
    match template {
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

// @table:decisions object=RetryPolicyAction module=error_fsm_op
const ERROR_RETRY_ACTION_TABLE: &[(RetryActionPredicate, RetryPolicyAction)] = &[
    (RetryActionPredicate::KindIs(ErrorKind::Aborted), RetryPolicyAction::Cancel),
    (RetryActionPredicate::NoLimit, RetryPolicyAction::Stop),
    (RetryActionPredicate::ExceedsLimit, RetryPolicyAction::Limit),
    (RetryActionPredicate::WithinLimit, RetryPolicyAction::Backoff),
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

/// `failed_attempt` is one-based. A retry after failure `max_transient_retries` is terminal.
/// Design's explicit 4xx allowance counts attempts, not retries.
pub fn evaluate_retry_policy_with_max_transient(
    kind: ErrorKind,
    failed_attempt: usize,
    _used_failover: bool,
    is_design: bool,
    max_transient_retries: usize,
) -> ErrorRetryDecision {
    use ErrorRetryDecision::*;
    let limit = appsdk_table_engine::find_rule(ERROR_RETRY_LIMIT_TABLE, |r| {
        r.kind == kind && (!r.design_only || is_design)
    })
    .expect("unique table rule")
    .map(|r| {
        if r.design_only {
            (r.allowed_retries, r.reported_limit)
        } else {
            (max_transient_retries, max_transient_retries)
        }
    });
    let action = appsdk_table_engine::decide(
        ERROR_RETRY_ACTION_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |(predicate, _)| {
            retry_action_matches(*predicate, kind, limit.map(|(allowed, _)| allowed), failed_attempt)
        },
        |row| Ok(*row),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .expect("complete retry policy")
    .1;
    match action {
        RetryPolicyAction::Cancel => Abort,
        RetryPolicyAction::Stop => StopNoRetry,
        RetryPolicyAction::Limit => Exhausted { max_attempts: limit.expect("bounded policy").1 },
        RetryPolicyAction::Backoff => Retry {
            delay_secs: crate::retry_op::compute_backoff_delay_ms(
                failed_attempt, 2_000, crate::retry_op::DEFAULT_MAX_BACKOFF_MS, 20,
            ) / 1_000,
            max_attempts: limit.expect("bounded policy").1,
        },
    }
}

/// `failed_attempt` is one-based. A retry after failure ten is request eleven.
/// Design's explicit 4xx allowance counts attempts, not retries.
pub fn evaluate_retry_policy(
    kind: ErrorKind,
    failed_attempt: usize,
    used_failover: bool,
    is_design: bool,
) -> ErrorRetryDecision {
    evaluate_retry_policy_with_max_transient(
        kind,
        failed_attempt,
        used_failover,
        is_design,
        crate::retry_op::MAX_TRANSIENT_RETRIES,
    )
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
    fn custom_max_transient_retries_alters_error_retry_policy() {
        assert!(matches!(
            evaluate_retry_policy_with_max_transient(ErrorKind::Upstream5xx, 3, false, false, 2),
            ErrorRetryDecision::Exhausted { max_attempts: 2 }
        ));
        assert!(matches!(
            evaluate_retry_policy_with_max_transient(ErrorKind::Upstream5xx, 3, false, false, 5),
            ErrorRetryDecision::Retry { max_attempts: 5, .. }
        ));
        // Design 4xx keeps its explicit table allowance regardless of transient retry limit.
        assert!(matches!(
            evaluate_retry_policy_with_max_transient(ErrorKind::Client4xx, 2, false, true, 1),
            ErrorRetryDecision::Retry { max_attempts: DESIGN_MAX_4XX_RETRY_ATTEMPTS, .. }
        ));
    }
}

