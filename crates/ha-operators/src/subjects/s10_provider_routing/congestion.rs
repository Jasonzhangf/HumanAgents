// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, mux};
use super::*;

// ---------------------------------------------------------------------------
// 3. S10ProviderCongestionAdmit & S10ProviderCongestionFeedback:
//    Pure table-driven congestion admission, AIMD cap, cooldown & feedback chips
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCongestionGateAction {
    Admit,
    WaitCooldown,
    WaitInflightSlot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionGateRule {
    pub cooldown_active: Option<bool>,
    pub slot_exhausted: Option<bool>,
    pub action: ProviderCongestionGateAction,
}

// @table:decisions object=ProviderCongestionGate module=s10_provider_routing
pub const PROVIDER_CONGESTION_GATE_TABLE: &[ProviderCongestionGateRule] = &[
    ProviderCongestionGateRule {
        cooldown_active: Some(true),
        slot_exhausted: None,
        action: ProviderCongestionGateAction::WaitCooldown,
    },
    ProviderCongestionGateRule {
        cooldown_active: Some(false),
        slot_exhausted: Some(true),
        action: ProviderCongestionGateAction::WaitInflightSlot,
    },
    ProviderCongestionGateRule {
        cooldown_active: Some(false),
        slot_exhausted: Some(false),
        action: ProviderCongestionGateAction::Admit,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionSignalRule {
    pub is_success: bool,
    pub error_kind: Option<ErrorKind>,
    pub signal: ProviderCongestionSignal,
    pub is_congestion: bool,
    pub notify_waiters: bool,
}

// @table:decisions object=ProviderCongestionSignal module=s10_provider_routing
pub const PROVIDER_CONGESTION_SIGNAL_TABLE: &[ProviderCongestionSignalRule] = &[
    ProviderCongestionSignalRule {
        is_success: true,
        error_kind: None,
        signal: ProviderCongestionSignal::Success,
        is_congestion: false,
        notify_waiters: true,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::RateLimited),
        signal: ProviderCongestionSignal::RateLimited,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::HeaderTimeout),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::StreamIdleTimeout),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Upstream5xx),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::StreamDecode),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Aborted),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Network),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Client4xx),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::NonRetryableConfig),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::ToolFailure),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Unknown),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionGateRequest {
    pub congestion: ProviderCongestionState,
    pub inflight: usize,
    pub now_ms: u64,
    pub stagger_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmittedProviderCongestionGate {
    Admit,
    WaitCooldown { wait_ms: u64 },
    WaitInflightSlot,
}

/// Table-driven S10 congestion admission & AIMD slot gate lookup (demoted from empty-cold-slot shell).
pub fn evaluate_provider_congestion_gate_with_table(
    table: &[ProviderCongestionGateRule],
    req: ProviderCongestionGateRequest,
) -> Result<AdmittedProviderCongestionGate, String> {
    let cooldown_active = req.congestion.cooldown_until_ms > req.now_ms;
    let cooldown_wait_ms = req
        .congestion
        .cooldown_until_ms
        .saturating_sub(req.now_ms)
        .saturating_add(req.stagger_ms);
    let slot_exhausted =
        req.congestion.max_inflight_cap > 0 && req.inflight >= req.congestion.max_inflight_cap;
    let row = appsdk_table_engine::find_rule(table, |r| {
        r.cooldown_active.map_or(true, |c| c == cooldown_active)
            && r.slot_exhausted.map_or(true, |s| s == slot_exhausted)
    })
    .map_err(|code| format!("PROVIDER_CONGESTION_GATE_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROVIDER_CONGESTION_GATE_TABLE missing rule for (cooldown_active={cooldown_active}, slot_exhausted={slot_exhausted})"
        )
    })?;
    Ok(mux::priority_mux(
        [
            (
                cmp::eq(row.action, ProviderCongestionGateAction::WaitCooldown),
                AdmittedProviderCongestionGate::WaitCooldown {
                    wait_ms: cooldown_wait_ms,
                },
            ),
            (
                cmp::eq(row.action, ProviderCongestionGateAction::WaitInflightSlot),
                AdmittedProviderCongestionGate::WaitInflightSlot,
            ),
        ],
        AdmittedProviderCongestionGate::Admit,
    ))
}

pub fn evaluate_provider_congestion_gate(
    req: ProviderCongestionGateRequest,
) -> Result<AdmittedProviderCongestionGate, String> {
    evaluate_provider_congestion_gate_with_table(PROVIDER_CONGESTION_GATE_TABLE, req)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionFeedbackRequest {
    pub prev_state: ProviderCongestionState,
    pub is_success: bool,
    pub error_kind: ErrorKind,
    pub attempt: usize,
    pub base_delay_ms: u64,
    pub now_ms: u64,
    pub jitter_seed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassifiedProviderCongestionSignal {
    pub prev_state: ProviderCongestionState,
    pub signal: ProviderCongestionSignal,
    pub is_congestion: bool,
    pub notify_waiters: bool,
    pub attempt: usize,
    pub base_delay_ms: u64,
    pub now_ms: u64,
    pub jitter_seed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmittedProviderCongestionFeedback {
    pub next_state: ProviderCongestionState,
    pub shared_cooldown_remaining_ms: u64,
    pub effective_retry_delay_ms: u64,
    pub notify_waiters: bool,
}

/// Cold policy table injected into `s10_provider_congestion_feedback` via `&S10ProviderCongestionPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S10ProviderCongestionPolicyTable {
    pub signal_rules: &'static [ProviderCongestionSignalRule],
}

pub const DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE: S10ProviderCongestionPolicyTable =
    S10ProviderCongestionPolicyTable {
        signal_rules: PROVIDER_CONGESTION_SIGNAL_TABLE,
    };

fn classify_provider_congestion_signal(
    policy: &S10ProviderCongestionPolicyTable,
    req: ProviderCongestionFeedbackRequest,
) -> Result<ClassifiedProviderCongestionSignal, String> {
    let row = appsdk_table_engine::find_rule(policy.signal_rules, |r| {
        r.is_success == req.is_success
            && r.error_kind.map_or(true, |k| k == req.error_kind)
    })
    .map_err(|code| format!("PROVIDER_CONGESTION_SIGNAL_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROVIDER_CONGESTION_SIGNAL_TABLE missing rule for (is_success={}, error_kind={:?})",
            req.is_success, req.error_kind
        )
    })?;
    Ok(ClassifiedProviderCongestionSignal {
        prev_state: req.prev_state,
        signal: row.signal,
        is_congestion: row.is_congestion,
        notify_waiters: row.notify_waiters,
        attempt: req.attempt,
        base_delay_ms: req.base_delay_ms,
        now_ms: req.now_ms,
        jitter_seed: req.jitter_seed,
    })
}

fn transition_provider_congestion_and_delay(
    _policy: &S10ProviderCongestionPolicyTable,
    classified: ClassifiedProviderCongestionSignal,
) -> Result<AdmittedProviderCongestionFeedback, String> {
    let next_state = evaluate_provider_congestion_transition(
        classified.prev_state,
        classified.signal,
        classified.now_ms,
        classified.jitter_seed,
    )?;
    let shared_cooldown_remaining_ms = next_state
        .cooldown_until_ms
        .saturating_sub(classified.now_ms);
    let effective_retry_delay_ms = mux::mux2_lazy(
        cmp::gt(classified.attempt, 0),
        classified,
        |c| {
            compute_effective_retry_delay_ms(
                c.attempt,
                c.base_delay_ms,
                shared_cooldown_remaining_ms,
                c.is_congestion,
                c.jitter_seed,
            )
        },
        |_| 0,
    );
    let notify_waiters = classified.notify_waiters
        && (next_state.max_inflight_cap != classified.prev_state.max_inflight_cap
            || next_state.level < classified.prev_state.level
            || next_state.cooldown_until_ms < classified.prev_state.cooldown_until_ms);
    Ok(AdmittedProviderCongestionFeedback {
        next_state,
        shared_cooldown_remaining_ms,
        effective_retry_delay_ms,
        notify_waiters,
    })
}

pub const CHIP_CHAIN_S10_PROVIDER_CONGESTION_FEEDBACK: ChipChainSpec<2> = ChipChainSpec::new(
    "S10ProviderCongestionFeedback",
    "provider_congestion_feedback_request",
    "admitted_provider_congestion_feedback",
    [
        ChipStepSpec::new("ClassifyProviderCongestionSignal", "provider_congestion_feedback_request", "classified_provider_congestion_signal", Effect::Pure),
        ChipStepSpec::new("TransitionProviderCongestionAndDelay", "classified_provider_congestion_signal", "admitted_provider_congestion_feedback", Effect::Pure),
    ],
);

/// Pure compile-time-typed S10 congestion feedback & backoff-delay chip.

pub fn s10_provider_congestion_feedback(
) -> impl CompositeChip<S10ProviderCongestionPolicyTable, ProviderCongestionFeedbackRequest, AdmittedProviderCongestionFeedback, > {
    Chain2::new(
        &CHIP_CHAIN_S10_PROVIDER_CONGESTION_FEEDBACK,
        classify_provider_congestion_signal,
        transition_provider_congestion_and_delay,
    )
}
