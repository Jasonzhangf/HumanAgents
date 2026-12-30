use ha_operators::fsm::error_fsm_op::{
    classify_error_recovery_class, format_user_facing_failure_notice,
};
use ha_operators::fsm::object_coupling_table::{
    resolve_outcome_delivery_journal_kind, resolve_outcome_delivery_journal_kinds,
    TaskOutcomeStatusBucket,
};
use ha_types::ErrorRecoveryClass;

#[test]
fn classify_error_recovery_class_covers_all_four_buckets() {
    // RecoverableInfra (even when retryable=false after retries exhausted)
    assert_eq!(
        classify_error_recovery_class("provider.network", "connection refused", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("provider.header_timeout", "timed out", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("provider.stream_error", "unexpected EOF", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("provider.503", "service unavailable", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("provider.429", "rate limit exceeded", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("custom.err", "daemon restart in progress", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("UPSTREAM_EMPTY_RESPONSE", "empty output", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class("unknown.transient", "mystery", true),
        ErrorRecoveryClass::RecoverableInfra
    );

    // RecoverableWithProviderSwitch
    assert_eq!(
        classify_error_recovery_class("agy.non_retryable", "bad request", false),
        ErrorRecoveryClass::RecoverableWithProviderSwitch
    );
    assert_eq!(
        classify_error_recovery_class("provider.resolve_failed", "no active provider", false),
        ErrorRecoveryClass::RecoverableWithProviderSwitch
    );
    assert_eq!(
        classify_error_recovery_class("provider.401", "unauthorized", false),
        ErrorRecoveryClass::RecoverableWithProviderSwitch
    );
    assert_eq!(
        classify_error_recovery_class("provider.404", "model not found", false),
        ErrorRecoveryClass::RecoverableWithProviderSwitch
    );
    assert_eq!(
        classify_error_recovery_class("turn.step_failed", "insufficient_quota", false),
        ErrorRecoveryClass::RecoverableWithProviderSwitch
    );
    assert_eq!(
        classify_error_recovery_class("turn.step_failed", "model unavailable", false),
        ErrorRecoveryClass::RecoverableWithProviderSwitch
    );

    // RequiresUserDecision (precedes generic auth/provider rules)
    assert_eq!(
        classify_error_recovery_class("approval_rejected", "denied", false),
        ErrorRecoveryClass::RequiresUserDecision
    );
    assert_eq!(
        classify_error_recovery_class("provider.401", "missing credential in keychain", false),
        ErrorRecoveryClass::RequiresUserDecision
    );
    assert_eq!(
        classify_error_recovery_class("tool.exec", "permission required to write /etc", false),
        ErrorRecoveryClass::RequiresUserDecision
    );

    // TerminalLogic
    assert_eq!(
        classify_error_recovery_class("turn.anti_spin", "anti-spin breaker tripped", false),
        ErrorRecoveryClass::TerminalLogic
    );
    assert_eq!(
        classify_error_recovery_class("task.quarantined", "poison pill detected", false),
        ErrorRecoveryClass::TerminalLogic
    );
    assert_eq!(
        classify_error_recovery_class("turn.missing_exit_contract", "invalid contract", false),
        ErrorRecoveryClass::TerminalLogic
    );
    assert_eq!(
        classify_error_recovery_class("task.aborted", "cancelled", false),
        ErrorRecoveryClass::TerminalLogic
    );
    assert_eq!(
        classify_error_recovery_class("unknown.fatal", "thereof", false),
        ErrorRecoveryClass::TerminalLogic
    );
}

#[test]
fn outcome_delivery_journal_kinds_unify_failed_and_error() {
    assert_eq!(
        resolve_outcome_delivery_journal_kind(TaskOutcomeStatusBucket::Failed),
        Some("task.failed")
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kinds(TaskOutcomeStatusBucket::Failed),
        &["task.failed", "task.error"]
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kinds(TaskOutcomeStatusBucket::Blocked),
        &["task.blocked"]
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kinds(TaskOutcomeStatusBucket::Stopped),
        &["task.stopped"]
    );
    assert!(resolve_outcome_delivery_journal_kinds(TaskOutcomeStatusBucket::SucceededOrClosed).is_empty());
    assert!(resolve_outcome_delivery_journal_kinds(TaskOutcomeStatusBucket::Live).is_empty());
}

#[test]
fn user_facing_failure_notice_contains_required_fields() {
    let notice = format_user_facing_failure_notice(
        "排查网络问题",
        "model not found: bad-model",
        Some("provider.404"),
        Some("rcc"),
        Some("bad-model"),
        ErrorRecoveryClass::RecoverableWithProviderSwitch,
    );
    assert!(notice.contains("排查网络问题"));
    assert!(notice.contains("model not found: bad-model"));
    assert!(notice.contains("provider.404"));
    assert!(notice.contains("rcc / bad-model"));
    assert!(notice.contains("recoverable_with_provider_switch"));
    assert!(notice.contains("恢复继续"));
}

#[test]
fn classify_error_recovery_class_treats_transient_storage_io_as_recoverable_infra() {
    assert_eq!(
        classify_error_recovery_class("retry.journal", "io error: File exists (os error 17)", false),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class(
            "turn.step_failed",
            "retry.journal: io error: File exists (os error 17)",
            false,
        ),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class(
            "timer.delivery",
            "io error: No such file or directory (os error 2)",
            false,
        ),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class(
            "turn.step_failed",
            "io error: Input/output error (os error 5)",
            false,
        ),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class(
            "turn.step_failed",
            "io error: Device or resource busy (os error 16)",
            false,
        ),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class(
            "turn.step_failed",
            "io error: Read-only file system (os error 30)",
            false,
        ),
        ErrorRecoveryClass::RecoverableInfra
    );
    assert_eq!(
        classify_error_recovery_class(
            "checkpoint.write_failed",
            "io error: No such file or directory (os error 2)",
            false,
        ),
        ErrorRecoveryClass::RecoverableInfra
    );
}
