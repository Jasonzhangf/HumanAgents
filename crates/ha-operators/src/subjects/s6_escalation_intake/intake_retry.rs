// @chip:circuit-pure
use pipeline_runtime::operators::mux;
// ---------------------------------------------------------------------------
// Intake retry timeout streak + backoff base plan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntakeRetryPlan {
    pub timeout_streak: usize,
    pub base_delay_ms: u64,
}

#[derive(Debug, Clone, Copy)]
struct IntakeRetryRule {
    error_code: &'static str,
    increments_timeout_streak: bool,
    base_delay_ms: u64,
}

// @table:decisions object=IntakeRetry module=s6_escalation_intake
const INTAKE_RETRY_RULE_TABLE: &[IntakeRetryRule] = &[
    IntakeRetryRule {
        error_code: "provider.first_response_timeout",
        increments_timeout_streak: true,
        base_delay_ms: 2_000,
    },
    IntakeRetryRule {
        error_code: "*",
        increments_timeout_streak: false,
        base_delay_ms: 2_000,
    },
];

/// Plans the timeout streak increment and base retry backoff for a retryable intake error.
pub fn plan_intake_retry(error_code: &str, current_timeout_streak: usize) -> IntakeRetryPlan {
    let rule = appsdk_table_engine::decide(
        INTAKE_RETRY_RULE_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |r| r.error_code == error_code || r.error_code == "*",
        |r| Ok(*r),
    )
    .expect("INTAKE_RETRY_RULE_TABLE must be valid")
    .into_iter()
    .next()
    .expect("INTAKE_RETRY_RULE_TABLE must contain a default row");
    IntakeRetryPlan {
        timeout_streak: mux::mux2(
            rule.increments_timeout_streak,
            current_timeout_streak.saturating_add(1),
            0,
        ),
        base_delay_ms: rule.base_delay_ms,
    }
}
