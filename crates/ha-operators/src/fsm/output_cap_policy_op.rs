// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure Table-Driven Output-Cap Fitting & Truncation Recovery Policies
//! (inspired by DSH `LlmRuntime.fitOutputCap` + `agent/request-finish`).
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use pipeline_runtime::operators::{cmp, logic, mux};

pub const MIN_FITTED_OUTPUT_TOKENS: u64 = 1_024;
pub const OUTPUT_CAP_SAFETY_MARGIN_TOKENS: usize = 1_024;
pub const MAX_TRUNCATION_COMPACT_RETRIES: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputCapFitDecision {
    pub effective_max_tokens: u64,
    pub was_reduced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputCapFitKind {
    KeepConfigured,
    FitToRemaining,
    ClampToFloor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputCapFitPolicyRule {
    pub fits_configured: Option<bool>,
    pub remaining_above_floor: Option<bool>,
    pub kind: OutputCapFitKind,
}

// @table:decisions object=OutputCapFitPolicy module=output_cap_policy_op
pub const OUTPUT_CAP_FIT_POLICY_TABLE: &[OutputCapFitPolicyRule] = &[
    OutputCapFitPolicyRule {
        fits_configured: Some(true),
        remaining_above_floor: None,
        kind: OutputCapFitKind::KeepConfigured,
    },
    OutputCapFitPolicyRule {
        fits_configured: Some(false),
        remaining_above_floor: Some(true),
        kind: OutputCapFitKind::FitToRemaining,
    },
    OutputCapFitPolicyRule {
        fits_configured: Some(false),
        remaining_above_floor: Some(false),
        kind: OutputCapFitKind::ClampToFloor,
    },
];

/// Computes the ephemeral outbound `max_tokens` for a single request using explicit
/// `(min_fitted_output_tokens, safety_margin_tokens)` tunables without mutating config.
pub fn evaluate_fitted_output_cap_with_tunables(
    window_tokens: usize,
    estimated_input_tokens: usize,
    configured_max_tokens: u64,
    min_fitted_output_tokens: u64,
    safety_margin_tokens: usize,
) -> OutputCapFitDecision {
    let available = window_tokens
        .saturating_sub(estimated_input_tokens)
        .saturating_sub(safety_margin_tokens) as u64;
    let fits_configured = logic::or(
        cmp::eq(configured_max_tokens, 0),
        cmp::le(configured_max_tokens, available),
    );
    let remaining_above_floor = cmp::ge(available, min_fitted_output_tokens);

    let kind = appsdk_table_engine::decide(
        &OUTPUT_CAP_FIT_POLICY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| {
            logic::and(
                r.fits_configured.is_none_or(|v| cmp::eq(v, fits_configured)),
                r.remaining_above_floor
                    .is_none_or(|v| cmp::eq(v, remaining_above_floor)),
            )
        },
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.kind)
    .expect("OUTPUT_CAP_FIT_POLICY_TABLE is total");

    let is_keep = cmp::eq(kind, OutputCapFitKind::KeepConfigured);
    let is_fit = cmp::eq(kind, OutputCapFitKind::FitToRemaining);
    let floor = min_fitted_output_tokens.min(configured_max_tokens);
    mux::mux2(
        is_keep,
        OutputCapFitDecision {
            effective_max_tokens: configured_max_tokens,
            was_reduced: false,
        },
        mux::mux2(
            is_fit,
            OutputCapFitDecision {
                effective_max_tokens: available,
                was_reduced: cmp::lt(available, configured_max_tokens),
            },
            OutputCapFitDecision {
                effective_max_tokens: floor,
                was_reduced: cmp::lt(floor, configured_max_tokens),
            },
        ),
    )
}

/// Computes the ephemeral outbound `max_tokens` for a single request without mutating config.
pub fn evaluate_fitted_output_cap(
    window_tokens: usize,
    estimated_input_tokens: usize,
    configured_max_tokens: u64,
) -> OutputCapFitDecision {
    evaluate_fitted_output_cap_with_tunables(
        window_tokens,
        estimated_input_tokens,
        configured_max_tokens,
        MIN_FITTED_OUTPUT_TOKENS,
        OUTPUT_CAP_SAFETY_MARGIN_TOKENS,
    )
}

// Non-table constant whitelist of finish reasons that indicate token-cap truncation.
pub const FINISH_REASON_TRUNCATION_TABLE: &[&str] = &[
    "length",
    "max_tokens",
    "max_output_tokens",
];

pub fn is_max_tokens_finish_reason(reason: Option<&str>) -> bool {
    reason.is_some_and(|raw| {
        let lower = raw.trim().to_ascii_lowercase();
        FINISH_REASON_TRUNCATION_TABLE.contains(&lower.as_str())
    })
}

pub const TRUNCATION_ERROR_PHRASE_TABLE: &[&str] = &[
    "max_tokens",
    "max_output_tokens",
    "finish_reason=length",
    "finish_reason: length",
    "truncated",
    "token limit",
    "output length",
];

/// Returns true when a codec error represents a provider token-cap truncation eligible for
/// automatic checkpoint compaction and retry (strictly scoped to `provider.incomplete`).
pub fn is_truncation_codec_error(error_code: &str, error_message: &str) -> bool {
    let lower = error_message.to_ascii_lowercase();
    let matches_phrase = appsdk_table_engine::decide(
        &TRUNCATION_ERROR_PHRASE_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |phrase| lower.contains(**phrase),
        |phrase| Ok(**phrase),
    )
    .ok()
    .is_some_and(|hits| !hits.is_empty());
    logic::and(cmp::eq(error_code.trim(), "provider.incomplete"), matches_phrase)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TruncationRecoveryFacts {
    pub was_cap_reduced: bool,
    pub is_max_tokens_finish: bool,
    pub is_pending_rotation: bool,
    pub retries_used: u8,
    pub has_compactable_history: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruncationRecoveryAction {
    DiscardCompactAndRetry,
    KeepResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TruncationRecoveryRule {
    pub was_cap_reduced: Option<bool>,
    pub is_max_tokens_finish: Option<bool>,
    pub is_pending_rotation: Option<bool>,
    pub retry_budget_available: Option<bool>,
    pub has_compactable_history: Option<bool>,
    pub action: TruncationRecoveryAction,
}

// @table:decisions object=TruncationRecoveryPolicy module=output_cap_policy_op
pub const TRUNCATION_RECOVERY_POLICY_TABLE: &[TruncationRecoveryRule] = &[
    TruncationRecoveryRule {
        was_cap_reduced: Some(true),
        is_max_tokens_finish: Some(true),
        is_pending_rotation: Some(false),
        retry_budget_available: Some(true),
        has_compactable_history: Some(true),
        action: TruncationRecoveryAction::DiscardCompactAndRetry,
    },
    TruncationRecoveryRule {
        was_cap_reduced: None,
        is_max_tokens_finish: None,
        is_pending_rotation: None,
        retry_budget_available: None,
        has_compactable_history: None,
        action: TruncationRecoveryAction::KeepResponse,
    },
];

pub fn evaluate_truncation_recovery(facts: TruncationRecoveryFacts) -> TruncationRecoveryAction {
    let budget_ok = cmp::lt(facts.retries_used, MAX_TRUNCATION_COMPACT_RETRIES);
    appsdk_table_engine::decide(
        &TRUNCATION_RECOVERY_POLICY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| {
            logic::and(
                logic::and3(
                    r.was_cap_reduced.is_none_or(|v| cmp::eq(v, facts.was_cap_reduced)),
                    r.is_max_tokens_finish
                        .is_none_or(|v| cmp::eq(v, facts.is_max_tokens_finish)),
                    r.is_pending_rotation
                        .is_none_or(|v| cmp::eq(v, facts.is_pending_rotation)),
                ),
                logic::and(
                    r.retry_budget_available.is_none_or(|v| cmp::eq(v, budget_ok)),
                    r.has_compactable_history
                        .is_none_or(|v| cmp::eq(v, facts.has_compactable_history)),
                ),
            )
        },
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.action)
    .expect("TRUNCATION_RECOVERY_POLICY_TABLE has terminal fallback rule")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_codec_error_rejects_content_length_mismatch_and_matches_explicit_phrases() {
        assert!(!is_truncation_codec_error(
            "provider.incomplete",
            "HTTP 502: content length mismatch while reading stream",
        ));
        assert!(!is_truncation_codec_error(
            "provider.network",
            "response truncated at max_tokens",
        ));
        for msg in [
            "hit max_tokens limit",
            "exceeded max_output_tokens",
            "stop with finish_reason=length",
            "stop with finish_reason: length",
            "stream output truncated",
            "reached model token limit",
            "output length exceeded budget",
        ] {
            assert!(
                is_truncation_codec_error("provider.incomplete", msg),
                "expected truncation match for: {msg}"
            );
        }
    }

    #[test]
    fn fitted_output_cap_respects_custom_tunables() {
        let decision = evaluate_fitted_output_cap_with_tunables(
            10_000,
            6_000,
            8_000,
            2_048,
            2_000,
        );
        // available = 10_000 - 6_000 - 2_000 = 2_000 (< floor 2_048) -> ClampToFloor(2_048)
        assert_eq!(decision.effective_max_tokens, 2_048);
        assert!(decision.was_reduced);
    }
}
