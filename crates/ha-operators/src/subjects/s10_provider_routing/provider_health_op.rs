use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderHealthPolicy {
    pub failure_threshold_open: u32,
    pub base_cooldown_ms: u64,
    pub max_cooldown_ms: u64,
    pub degraded_latency_ms: u64,
    pub latency_window_ms: u64,
    pub min_latency_samples_for_degrade: usize,
    pub max_latency_samples: usize,
}

// @table:decisions object=ProviderHealthPolicy module=provider_health_op
pub const PROVIDER_HEALTH_POLICY_TABLE: &[ProviderHealthPolicy] = &[ProviderHealthPolicy {
    failure_threshold_open: 3,
    base_cooldown_ms: 60_000,
    max_cooldown_ms: 600_000,
    degraded_latency_ms: 45_000,
    latency_window_ms: 600_000,
    min_latency_samples_for_degrade: 3,
    max_latency_samples: 128,
}];

pub const FAILURE_THRESHOLD_OPEN: u32 = PROVIDER_HEALTH_POLICY_TABLE[0].failure_threshold_open;
pub const BASE_COOLDOWN_MS: u64 = PROVIDER_HEALTH_POLICY_TABLE[0].base_cooldown_ms;
pub const MAX_COOLDOWN_MS: u64 = PROVIDER_HEALTH_POLICY_TABLE[0].max_cooldown_ms;
pub const DEGRADED_LATENCY_MS: u64 = PROVIDER_HEALTH_POLICY_TABLE[0].degraded_latency_ms;
pub const LATENCY_WINDOW_MS: u64 = PROVIDER_HEALTH_POLICY_TABLE[0].latency_window_ms;
pub const MIN_LATENCY_SAMPLES_FOR_DEGRADE: usize = PROVIDER_HEALTH_POLICY_TABLE[0].min_latency_samples_for_degrade;
pub const MAX_LATENCY_SAMPLES: usize = PROVIDER_HEALTH_POLICY_TABLE[0].max_latency_samples;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPoolHealthTier {
    Healthy,
    Degraded,
    Outage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum CircuitState {
    #[default]
    Unknown,
    Healthy,
    Degraded,
    Open,
    HalfOpen,
}


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealthState {
    pub provider_id: String,
    pub circuit: CircuitState,
    pub consecutive_failures: u32,
    pub consecutive_successes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_ms: Option<u64>,
    pub total_probes: u64,
    pub total_failures: u64,
    pub failover_count: u64,
    /// Bounded 10-minute rolling window of `(ts_ms, latency_ms)` for successful requests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_latencies: Vec<(u64, u64)>,
    /// Bounded 10-minute rolling window of `(ts_ms, ok, latency_ms)` for real inference outcomes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_outcomes: Vec<(u64, bool, u64)>,
}

impl ProviderHealthState {
    pub fn new(provider_id: &str) -> Self {
        Self {
            provider_id: canonical_provider_id(provider_id).to_string(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffectiveCircuitAction {
    Evaluate(crate::fsm::CircuitOp),
    StaticUnknown,
    KeepCurrent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EffectiveCircuitPolicyRule {
    has_recent: bool,
    has_tail_failures: Option<bool>,
    has_last_probe: Option<bool>,
    last_probe_expired: Option<bool>,
    circuit_is_open: Option<bool>,
    action: EffectiveCircuitAction,
}

// @table:decisions object=EffectiveCircuitPolicy module=provider-health
const EFFECTIVE_CIRCUIT_POLICY_TABLE: &[EffectiveCircuitPolicyRule] = &[
    EffectiveCircuitPolicyRule {
        has_recent: true,
        has_tail_failures: Some(false),
        has_last_probe: None,
        last_probe_expired: None,
        circuit_is_open: None,
        action: EffectiveCircuitAction::Evaluate(crate::fsm::CircuitOp::RecordSuccess),
    },
    EffectiveCircuitPolicyRule {
        has_recent: true,
        has_tail_failures: Some(true),
        has_last_probe: None,
        last_probe_expired: None,
        circuit_is_open: None,
        action: EffectiveCircuitAction::Evaluate(crate::fsm::CircuitOp::RecordFailure),
    },
    EffectiveCircuitPolicyRule {
        has_recent: false,
        has_tail_failures: None,
        has_last_probe: Some(false),
        last_probe_expired: None,
        circuit_is_open: None,
        action: EffectiveCircuitAction::StaticUnknown,
    },
    EffectiveCircuitPolicyRule {
        has_recent: false,
        has_tail_failures: None,
        has_last_probe: Some(true),
        last_probe_expired: Some(true),
        circuit_is_open: None,
        action: EffectiveCircuitAction::Evaluate(crate::fsm::CircuitOp::ResetToUnknown),
    },
    EffectiveCircuitPolicyRule {
        has_recent: false,
        has_tail_failures: None,
        has_last_probe: Some(true),
        last_probe_expired: Some(false),
        circuit_is_open: Some(true),
        action: EffectiveCircuitAction::Evaluate(crate::fsm::CircuitOp::ProbeCooldown),
    },
    EffectiveCircuitPolicyRule {
        has_recent: false,
        has_tail_failures: None,
        has_last_probe: Some(true),
        last_probe_expired: Some(false),
        circuit_is_open: Some(false),
        action: EffectiveCircuitAction::KeepCurrent,
    },
];

/// Evaluates whether a sample timestamp `sample_ts_ms` has aged strictly past `LATENCY_WINDOW_MS`
/// (`now_ms - sample_ts_ms > LATENCY_WINDOW_MS`, retaining exact boundary `== LATENCY_WINDOW_MS`)
/// via `SharedTimeWindowChip`.
fn is_latency_window_expired(now_ms: u64, sample_ts_ms: u64) -> bool {
    crate::shared_chips::eval_shared_time_window(
        now_ms,
        sample_ts_ms,
        LATENCY_WINDOW_MS.saturating_add(1),
    )
    .expired
}

/// Evaluates provider circuit state against explicit `rules` STRICTLY from real inference outcomes
/// within the past 10 minutes (`LATENCY_WINDOW_MS`). Never collapses table conflicts or errors
/// into `Unknown` or the original state.
pub fn effective_circuit_state_with_rules(
    st: &ProviderHealthState,
    now_ms: u64,
    rules: &[pipeline_runtime::ontology::TransitionRule<crate::provider_health_op::CircuitState, crate::fsm::circuit_fsm_op::CircuitFactOp, ()>],
) -> Result<CircuitState, String> {
    let mut has_recent = false;
    let mut tail_failures: u32 = 0;
    for &(ts, ok, _) in &st.recent_outcomes {
        if !is_latency_window_expired(now_ms, ts) {
            has_recent = true;
            if ok {
                tail_failures = 0;
            } else {
                tail_failures = tail_failures.saturating_add(1);
            }
        }
    }

    let has_tail_failures = tail_failures > 0;
    let has_last_probe = st.last_probe_at_ms.is_some();
    let last_probe_expired = st
        .last_probe_at_ms
        .is_some_and(|last_ts| is_latency_window_expired(now_ms, last_ts));
    let circuit_is_open = st.circuit == CircuitState::Open;
    let cooldown_expired =
        crate::fsm::circuit_fsm_op::is_circuit_cooldown_expired(now_ms, st.cooldown_until_ms);

    let policy = appsdk_table_engine::find_rule(EFFECTIVE_CIRCUIT_POLICY_TABLE, |row| {
        row.has_recent == has_recent
            && row
                .has_tail_failures
                .is_none_or(|expected| expected == has_tail_failures)
            && row
                .has_last_probe
                .is_none_or(|expected| expected == has_last_probe)
            && row
                .last_probe_expired
                .is_none_or(|expected| expected == last_probe_expired)
            && row
                .circuit_is_open
                .is_none_or(|expected| expected == circuit_is_open)
    })
    .map_err(str::to_owned)?
    .ok_or_else(|| "TABLE_NO_MATCH".to_string())?;

    match policy.action {
        EffectiveCircuitAction::StaticUnknown => Ok(CircuitState::Unknown),
        EffectiveCircuitAction::KeepCurrent => Ok(st.circuit),
        EffectiveCircuitAction::Evaluate(op) => {
            let failures_for_op = if has_recent {
                tail_failures
            } else {
                st.consecutive_failures
            };
            let facts = crate::fsm::circuit_fsm_op::CircuitTransitionFacts {
                threshold_reached: failures_for_op >= FAILURE_THRESHOLD_OPEN,
                cooldown_expired,
            };
            crate::fsm::circuit_fsm_op::evaluate_circuit_transition_with_rules(
                rules,
                st.circuit,
                op,
                facts,
            )
        }
    }
}

/// Evaluates provider circuit state STRICTLY from real inference outcomes within the past 10 minutes
/// (`LATENCY_WINDOW_MS`). Outcomes older than 10 minutes automatically expire back to `Unknown`.
/// Propagates explicit table errors/conflicts instead of collapsing to `Unknown` or original state.
pub fn effective_circuit_state(
    st: &ProviderHealthState,
    now_ms: u64,
) -> Result<CircuitState, String> {
    effective_circuit_state_with_rules(
        st,
        now_ms,
        crate::fsm::circuit_fsm_op::CIRCUIT_TRANSITIONS,
    )
}

pub fn rolling_10m_outcome_count(st: &ProviderHealthState, now_ms: u64) -> usize {
    let n = st
        .recent_outcomes
        .iter()
        .filter(|&&(ts, _, _)| !is_latency_window_expired(now_ms, ts))
        .count();
    if n > 0 {
        return n;
    }
    if st
        .last_probe_at_ms
        .is_some_and(|ts| !is_latency_window_expired(now_ms, ts))
        && (st.total_probes > 0 || st.consecutive_failures > 0 || st.last_success_at_ms.is_some())
    {
        1
    } else {
        0
    }
}

pub fn try_is_provider_routable_with_rules(
    st: &ProviderHealthState,
    now_ms: u64,
    rules: &[pipeline_runtime::ontology::TransitionRule<crate::provider_health_op::CircuitState, crate::fsm::circuit_fsm_op::CircuitFactOp, ()>],
) -> Result<bool, String> {
    let eff = effective_circuit_state_with_rules(st, now_ms, rules)?;
    crate::fsm::circuit_fsm_op::check_circuit_op_enabled_with_rules(
        rules,
        eff,
        crate::fsm::CircuitOp::RouteRequest,
    )
    .map_err(str::to_owned)
}

pub fn try_is_provider_routable(st: &ProviderHealthState, now_ms: u64) -> Result<bool, String> {
    try_is_provider_routable_with_rules(
        st,
        now_ms,
        crate::fsm::circuit_fsm_op::CIRCUIT_TRANSITIONS,
    )
}

pub fn is_provider_routable(st: &ProviderHealthState, now_ms: u64) -> bool {
    try_is_provider_routable(st, now_ms)
        .expect("validated CIRCUIT_TRANSITIONS table must not fail routability evaluation")
}

/// Computes `(avg_latency_ms, sample_count)` over the past 10 minutes (`LATENCY_WINDOW_MS`).
pub fn rolling_10m_latency_stats(st: &ProviderHealthState, now_ms: u64) -> (Option<u64>, usize) {
    let mut sum: u128 = 0;
    let mut count: usize = 0;
    for &(ts, lat) in &st.recent_latencies {
        if !is_latency_window_expired(now_ms, ts) {
            sum += lat as u128;
            count += 1;
        }
    }
    if count == 0 {
        (None, 0)
    } else {
        (Some((sum / count as u128) as u64), count)
    }
}

/// Returns true only when a provider has accumulated at least `MIN_LATENCY_SAMPLES_FOR_DEGRADE`
/// samples in the past 10 minutes AND its 10-minute rolling average latency >= `DEGRADED_LATENCY_MS`.
pub fn is_provider_latency_degraded(st: &ProviderHealthState, now_ms: u64) -> bool {
    let (avg_opt, count) = rolling_10m_latency_stats(st, now_ms);
    count >= MIN_LATENCY_SAMPLES_FOR_DEGRADE
        && avg_opt.unwrap_or(0) >= DEGRADED_LATENCY_MS
}

/// Evaluates global provider pool health tier across all enabled providers:
/// - `Outage`: at least one enabled provider has been probed AND ALL enabled providers are circuit-open.
/// - `Degraded`: at least half of probed enabled providers are Open/Degraded/HalfOpen OR have
///   sustained 10-minute rolling average latency `>= 45s` (>= 3 samples).
/// - `Healthy`: majority of probed enabled providers are healthy with normal 10-minute latency.
pub fn evaluate_pool_health_tier(
    enabled_ids: &[String],
    health_map: &BTreeMap<String, ProviderHealthState>,
    now_ms: u64,
) -> ProviderPoolHealthTier {
    if enabled_ids.is_empty() {
        return ProviderPoolHealthTier::Healthy;
    }
    let mut probed_count = 0usize;
    let mut open_count = 0usize;
    let mut degraded_count = 0usize;
    for raw_id in enabled_ids {
        let canon = canonical_provider_id(raw_id);
        let Some(h) = health_map.get(canon) else {
            continue;
        };
        if rolling_10m_outcome_count(h, now_ms) == 0 {
            continue;
        }
        probed_count += 1;
        match effective_circuit_state(h, now_ms)
            .expect("validated CIRCUIT_TRANSITIONS table must not fail health tier evaluation")
        {
            CircuitState::Open => open_count += 1,
            CircuitState::Degraded | CircuitState::HalfOpen => degraded_count += 1,
            CircuitState::Healthy => {
                if is_provider_latency_degraded(h, now_ms) {
                    degraded_count += 1;
                }
            }
            CircuitState::Unknown => {}
        }
    }
    let impaired_count = open_count + degraded_count;
    if probed_count > 0 && open_count == enabled_ids.len() {
        ProviderPoolHealthTier::Outage
    } else if probed_count > 0 && impaired_count * 2 >= probed_count {
        ProviderPoolHealthTier::Degraded
    } else {
        ProviderPoolHealthTier::Healthy
    }
}

/// Evaluates health tier strictly for a single role's configured provider chain (`role` primary +
/// role fallbacks + global fallbacks, or `default_provider` when role has no override).
/// An impaired provider in another role (or an impaired provider that still has a healthy,
/// non-latency-degraded fallback in this role's configured chain) will NOT degrade this role.
pub fn evaluate_role_health_tier(
    role: &str,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    global_fallbacks: &[String],
    default_provider: Option<&str>,
    _default_model: Option<&str>,
    health_map: &BTreeMap<String, ProviderHealthState>,
    now_ms: u64,
) -> ProviderPoolHealthTier {
    let mut candidates: Vec<String> = Vec::new();
    let push_enabled = |list: &mut Vec<String>, raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let pid_part = trimmed.split('/').next().unwrap_or(trimmed).trim();
        let canon = canonical_provider_id(pid_part).to_string();
        let enabled = provider_pool
            .get(&canon)
            .map(|e| e.enabled)
            .unwrap_or(false);
        if enabled && !list.contains(&canon) {
            list.push(canon);
        }
    };

    if let Some(cfg) = subagent_defaults.get(role) {
        if let Some(p) = cfg.provider.as_deref() {
            push_enabled(&mut candidates, p);
        }
        for fb in &cfg.fallback_providers {
            push_enabled(&mut candidates, fb);
        }
    }
    if candidates.is_empty() {
        if let Some(dp) = default_provider {
            push_enabled(&mut candidates, dp);
        }
    }
    for fb in global_fallbacks {
        push_enabled(&mut candidates, fb);
    }
    if candidates.is_empty() {
        for (pid, entry) in provider_pool {
            if entry.enabled {
                candidates.push(canonical_provider_id(pid).to_string());
            }
        }
    }
    if candidates.is_empty() {
        return ProviderPoolHealthTier::Healthy;
    }

    let mut probed_count = 0usize;
    let mut open_count = 0usize;
    let mut fast_healthy_count = 0usize;
    for canon in &candidates {
        let Some(h) = health_map.get(canon) else {
            fast_healthy_count += 1;
            continue;
        };
        if rolling_10m_outcome_count(h, now_ms) == 0 {
            fast_healthy_count += 1;
            continue;
        }
        probed_count += 1;
        match effective_circuit_state(h, now_ms)
            .expect("validated CIRCUIT_TRANSITIONS table must not fail health tier evaluation")
        {
            CircuitState::Open => open_count += 1,
            CircuitState::Healthy => {
                if !is_provider_latency_degraded(h, now_ms) {
                    fast_healthy_count += 1;
                }
            }
            CircuitState::Unknown => fast_healthy_count += 1,
            CircuitState::Degraded | CircuitState::HalfOpen => {}
        }
    }
    if probed_count > 0 && open_count == candidates.len() {
        ProviderPoolHealthTier::Outage
    } else if fast_healthy_count > 0 {
        ProviderPoolHealthTier::Healthy
    } else {
        ProviderPoolHealthTier::Degraded
    }
}

/// Evaluates `RecordSuccess` against `rules` first; on table error/conflict returns `Err`
/// with zero writes to `st`.
pub fn try_record_probe_success_with_rules(
    st: &mut ProviderHealthState,
    now_ms: u64,
    latency_ms: u64,
    model: Option<&str>,
    rules: &[pipeline_runtime::ontology::TransitionRule<crate::provider_health_op::CircuitState, crate::fsm::circuit_fsm_op::CircuitFactOp, ()>],
) -> Result<CircuitState, String> {
    let next_circuit = crate::fsm::circuit_fsm_op::evaluate_circuit_transition_with_rules(
        rules,
        st.circuit,
        crate::fsm::CircuitOp::RecordSuccess,
        crate::fsm::circuit_fsm_op::CircuitTransitionFacts {
            threshold_reached: false,
            cooldown_expired: false,
        },
    )?;
    st.circuit = next_circuit;
    st.consecutive_failures = 0;
    st.consecutive_successes = st.consecutive_successes.saturating_add(1);
    st.last_probe_at_ms = Some(now_ms);
    st.last_success_at_ms = Some(now_ms);
    st.last_latency_ms = Some(latency_ms);
    st.recent_latencies
        .retain(|&(ts, _)| !is_latency_window_expired(now_ms, ts));
    st.recent_latencies.push((now_ms, latency_ms));
    if st.recent_latencies.len() > MAX_LATENCY_SAMPLES {
        let drain_n = st.recent_latencies.len() - MAX_LATENCY_SAMPLES;
        st.recent_latencies.drain(0..drain_n);
    }
    st.recent_outcomes
        .retain(|&(ts, _, _)| !is_latency_window_expired(now_ms, ts));
    st.recent_outcomes.push((now_ms, true, latency_ms));
    if st.recent_outcomes.len() > MAX_LATENCY_SAMPLES {
        let drain_n = st.recent_outcomes.len() - MAX_LATENCY_SAMPLES;
        st.recent_outcomes.drain(0..drain_n);
    }
    if let Some(m) = parse_gate::first_non_empty(&[model.as_deref()]) {
        st.last_model = Some(m.to_string());
    }
    st.last_error = None;
    st.cooldown_until_ms = None;
    st.total_probes = st.total_probes.saturating_add(1);
    Ok(next_circuit)
}

pub fn record_probe_success(
    st: &mut ProviderHealthState,
    now_ms: u64,
    latency_ms: u64,
    model: Option<&str>,
) {
    try_record_probe_success_with_rules(
        st,
        now_ms,
        latency_ms,
        model,
        crate::fsm::circuit_fsm_op::CIRCUIT_TRANSITIONS,
    )
    .expect("validated CIRCUIT_TRANSITIONS table must authorize RecordSuccess");
}

/// Evaluates `RecordFailure` against `rules` first; on table error/conflict returns `Err`
/// with zero writes to `st`.
pub fn try_record_probe_failure_with_rules(
    st: &mut ProviderHealthState,
    now_ms: u64,
    latency_ms: u64,
    model: Option<&str>,
    error: &str,
    rules: &[pipeline_runtime::ontology::TransitionRule<crate::provider_health_op::CircuitState, crate::fsm::circuit_fsm_op::CircuitFactOp, ()>],
) -> Result<CircuitState, String> {
    let next_consecutive_failures = st.consecutive_failures.saturating_add(1);
    let next_circuit = crate::fsm::circuit_fsm_op::evaluate_circuit_transition_with_rules(
        rules,
        st.circuit,
        crate::fsm::CircuitOp::RecordFailure,
        crate::fsm::circuit_fsm_op::CircuitTransitionFacts {
            threshold_reached: next_consecutive_failures >= FAILURE_THRESHOLD_OPEN,
            cooldown_expired: false,
        },
    )?;

    st.consecutive_failures = next_consecutive_failures;
    st.consecutive_successes = 0;
    st.last_probe_at_ms = Some(now_ms);
    st.last_failure_at_ms = Some(now_ms);
    st.last_latency_ms = Some(latency_ms);
    if let Some(m) = parse_gate::first_non_empty(&[model.as_deref()]) {
        st.last_model = Some(m.to_string());
    }
    st.last_error = Some(error.chars().take(240).collect());
    st.total_probes = st.total_probes.saturating_add(1);
    st.total_failures = st.total_failures.saturating_add(1);
    st.recent_outcomes
        .retain(|&(ts, _, _)| !is_latency_window_expired(now_ms, ts));
    st.recent_outcomes.push((now_ms, false, latency_ms));
    if st.recent_outcomes.len() > MAX_LATENCY_SAMPLES {
        let drain_n = st.recent_outcomes.len() - MAX_LATENCY_SAMPLES;
        st.recent_outcomes.drain(0..drain_n);
    }

    st.circuit = next_circuit;
    if next_circuit == CircuitState::Open {
        let shift = next_consecutive_failures
            .saturating_sub(FAILURE_THRESHOLD_OPEN)
            .min(4);
        let cooldown = BASE_COOLDOWN_MS
            .saturating_mul(1u64 << shift)
            .min(MAX_COOLDOWN_MS);
        st.cooldown_until_ms = Some(now_ms.saturating_add(cooldown));
    } else {
        st.cooldown_until_ms = None;
    }
    Ok(next_circuit)
}

pub fn record_probe_failure(
    st: &mut ProviderHealthState,
    now_ms: u64,
    latency_ms: u64,
    model: Option<&str>,
    error: &str,
) {
    try_record_probe_failure_with_rules(
        st,
        now_ms,
        latency_ms,
        model,
        error,
        crate::fsm::circuit_fsm_op::CIRCUIT_TRANSITIONS,
    )
    .expect("validated CIRCUIT_TRANSITIONS table must authorize RecordFailure");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultProviderSelectionSource {
    ConfiguredDefault,
    RccResponses,
    HttpPool,
    AnyRoutablePool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultProviderSelectionRule {
    pub priority: u8,
    pub source: DefaultProviderSelectionSource,
    pub required_id: Option<&'static str>,
    pub required_kind: Option<&'static str>,
}

/// Priority-ordered default provider selection table evaluated by `appsdk_table_engine`
/// (`Mode::Ordered`). Occasional RCC timeouts leave `rcc-responses` in `Degraded` (routable),
/// so RCC is never hard-banned and remains eligible under standard recovery.
// @table:decisions object=DefaultProviderSelection module=provider-health
pub const DEFAULT_PROVIDER_SELECTION_TABLE: &[DefaultProviderSelectionRule] = &[
    DefaultProviderSelectionRule {
        priority: 1,
        source: DefaultProviderSelectionSource::ConfiguredDefault,
        required_id: None,
        required_kind: None,
    },
    DefaultProviderSelectionRule {
        priority: 2,
        source: DefaultProviderSelectionSource::RccResponses,
        required_id: Some("rcc-responses"),
        required_kind: None,
    },
    DefaultProviderSelectionRule {
        priority: 3,
        source: DefaultProviderSelectionSource::HttpPool,
        required_id: None,
        required_kind: Some("http"),
    },
    DefaultProviderSelectionRule {
        priority: 4,
        source: DefaultProviderSelectionSource::AnyRoutablePool,
        required_id: None,
        required_kind: None,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultProviderCandidateFact {
    pub provider_id: String,
    pub kind: String,
    pub is_configured_default: bool,
    pub routable: bool,
}

fn candidate_matches_default_rule(
    rule: &DefaultProviderSelectionRule,
    candidate: &DefaultProviderCandidateFact,
) -> bool {
    if !candidate.routable {
        return false;
    }
    match rule.source {
        DefaultProviderSelectionSource::ConfiguredDefault => candidate.is_configured_default,
        DefaultProviderSelectionSource::RccResponses => {
            rule.required_id.is_some_and(|id| candidate.provider_id == id)
        }
        DefaultProviderSelectionSource::HttpPool => {
            rule.required_kind.is_some_and(|kind| candidate.kind == kind)
        }
        DefaultProviderSelectionSource::AnyRoutablePool => true,
    }
}

/// Evaluates `rules` in declared priority order through `appsdk_table_engine::decide(Mode::Ordered)`
/// to choose the best currently routable default provider ID.
pub fn select_default_provider_with_rules<'a>(
    rules: &[DefaultProviderSelectionRule],
    candidates: &'a [DefaultProviderCandidateFact],
) -> Result<Option<&'a str>, &'static str> {
    let pick_for_rule = |rule: &DefaultProviderSelectionRule| -> Option<&'a str> {
        candidates
            .iter()
            .find(|cand| candidate_matches_default_rule(rule, cand))
            .map(|cand| cand.provider_id.as_str())
    };
    match appsdk_table_engine::decide(
        rules,
        appsdk_table_engine::Mode::Ordered,
        |rule| pick_for_rule(rule).is_some(),
        |rule| pick_for_rule(rule).ok_or("TABLE_NO_MATCH"),
    ) {
        Ok(mut plans) => Ok(plans.pop()),
        Err("TABLE_NO_MATCH") => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn select_default_provider(
    candidates: &[DefaultProviderCandidateFact],
) -> Result<Option<&str>, &'static str> {
    select_default_provider_with_rules(DEFAULT_PROVIDER_SELECTION_TABLE, candidates)
}

pub fn parse_fallback_entry(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((pid, model)) = trimmed.split_once('/') {
        let p = canonical_provider_id(pid.trim());
        let m = model.trim();
        if p.is_empty() {
            return None;
        }
        Some((p.to_string(), if m.is_empty() { None } else { Some(m.to_string()) }))
    } else {
        Some((canonical_provider_id(trimmed).to_string(), None))
    }
}

/// Resolves an ordered multi-level backup provider chain for `role_key`, prioritizing
/// routable (non-circuit-open) enabled providers while excluding `exclude_providers`.
pub fn resolve_ordered_fallback_chain(
    role_key: &str,
    exclude_providers: &[String],
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    global_fallback_providers: &[String],
    default_provider_id: Option<&str>,
    default_model_id: Option<&str>,
    health_map: &BTreeMap<String, ProviderHealthState>,
    now_ms: u64,
) -> Vec<(String, Option<String>)> {
    let role_cfg = subagent_defaults.get(role_key);
    let strategy = role_cfg
        .and_then(|c| c.failover_strategy.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("on_failure");
    if strategy.eq_ignore_ascii_case("disabled") || strategy.eq_ignore_ascii_case("none") {
        return Vec::new();
    }

    let mut excluded: HashSet<String> = exclude_providers
        .iter()
        .map(|p| canonical_provider_id(p).to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut raw_candidates: Vec<(String, Option<String>)> = Vec::new();
    let push_if_valid = |out: &mut Vec<(String, Option<String>)>,
                         pid: String,
                         model: Option<String>,
                         seen: &mut HashSet<String>| {
        let canon = canonical_provider_id(&pid).to_string();
        if canon.is_empty() || seen.contains(&canon) {
            return;
        }
        if !provider_pool.get(&canon).map(|e| e.enabled).unwrap_or(false) {
            return;
        }
        seen.insert(canon.clone());
        out.push((canon, model));
    };

    // 1. Role explicit multi-level fallback_providers list
    if let Some(rc) = role_cfg {
        for item in &rc.fallback_providers {
            if let Some((pid, model)) = parse_fallback_entry(item) {
                push_if_valid(&mut raw_candidates, pid, model, &mut excluded);
            }
        }
        // 2. Role legacy single fallback_provider
        if let Some(fp) = parse_gate::first_non_empty(&[rc.fallback_provider.as_deref()]) {
            let fm = rc
                .fallback_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            push_if_valid(&mut raw_candidates, fp.to_string(), fm, &mut excluded);
        }
    }

    // 3. Global/project default fallback chain — ONLY used when role has no explicit fallback
    //    (strict override semantics: Role > Project Default > Global Role > Global Default).
    if raw_candidates.is_empty() {
        for item in global_fallback_providers {
            if let Some((pid, model)) = parse_fallback_entry(item) {
                push_if_valid(&mut raw_candidates, pid, model, &mut excluded);
            }
        }
    }
    let _unused_defaults = (default_provider_id, default_model_id);

    // Partition: healthy/routable first, circuit-open last (preserving relative priority order)
    let mut routable = Vec::new();
    let mut circuit_open = Vec::new();
    for cand in raw_candidates {
        let ok = health_map
            .get(&cand.0)
            .map(|h| is_provider_routable(h, now_ms))
            .unwrap_or(true);
        if ok {
            routable.push(cand);
        } else {
            circuit_open.push(cand);
        }
    }
    routable.extend(circuit_open);
    routable
}

