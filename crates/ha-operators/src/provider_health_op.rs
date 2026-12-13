use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const FAILURE_THRESHOLD_OPEN: u32 = 3;
pub const BASE_COOLDOWN_MS: u64 = 60_000;
pub const MAX_COOLDOWN_MS: u64 = 600_000;
pub const DEGRADED_LATENCY_MS: u64 = 45_000;
pub const LATENCY_WINDOW_MS: u64 = 600_000; // 10-minute rolling window
pub const MIN_LATENCY_SAMPLES_FOR_DEGRADE: usize = 3;
pub const MAX_LATENCY_SAMPLES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPoolHealthTier {
    Healthy,
    Degraded,
    Outage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CircuitState {
    Unknown,
    Healthy,
    Degraded,
    Open,
    HalfOpen,
}

impl Default for CircuitState {
    fn default() -> Self {
        Self::Unknown
    }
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

/// Evaluates provider circuit state STRICTLY from real inference outcomes within the past 10 minutes
/// (`LATENCY_WINDOW_MS`). Outcomes older than 10 minutes automatically expire back to `Unknown`.
pub fn effective_circuit_state(st: &ProviderHealthState, now_ms: u64) -> CircuitState {
    let cutoff = now_ms.saturating_sub(LATENCY_WINDOW_MS);
    let mut has_recent = false;
    let mut tail_failures: u32 = 0;
    for &(ts, ok, _) in &st.recent_outcomes {
        if ts >= cutoff {
            has_recent = true;
            if ok {
                tail_failures = 0;
            } else {
                tail_failures = tail_failures.saturating_add(1);
            }
        }
    }
    if has_recent {
        let op = if tail_failures == 0 {
            crate::fsm::CircuitOp::RecordSuccess
        } else {
            crate::fsm::CircuitOp::RecordFailure
        };
        let cooldown_expired = st
            .cooldown_until_ms
            .map(|until| now_ms >= until)
            .unwrap_or(false);
        return crate::fsm::evaluate_circuit_transition(
            st.circuit,
            op,
            tail_failures,
            FAILURE_THRESHOLD_OPEN,
            cooldown_expired,
        )
        .unwrap_or(CircuitState::Unknown);
    }
    // Backward-compat fallback when deserializing older snapshots without `recent_outcomes`:
    // still enforce strict 10-minute expiry on `last_probe_at_ms`.
    if let Some(last_ts) = st.last_probe_at_ms {
        if last_ts < cutoff {
            return crate::fsm::evaluate_circuit_transition(
                st.circuit,
                crate::fsm::CircuitOp::ResetToUnknown,
                0,
                FAILURE_THRESHOLD_OPEN,
                false,
            )
            .unwrap_or(CircuitState::Unknown);
        }
    } else {
        return CircuitState::Unknown;
    }
    if st.circuit == CircuitState::Open {
        let cooldown_expired = st
            .cooldown_until_ms
            .map(|until| now_ms >= until)
            .unwrap_or(false);
        return crate::fsm::evaluate_circuit_transition(
            st.circuit,
            crate::fsm::CircuitOp::ProbeCooldown,
            st.consecutive_failures,
            FAILURE_THRESHOLD_OPEN,
            cooldown_expired,
        )
        .unwrap_or(st.circuit);
    }
    st.circuit
}

pub fn rolling_10m_outcome_count(st: &ProviderHealthState, now_ms: u64) -> usize {
    let cutoff = now_ms.saturating_sub(LATENCY_WINDOW_MS);
    let n = st.recent_outcomes.iter().filter(|&&(ts, _, _)| ts >= cutoff).count();
    if n > 0 {
        return n;
    }
    if st.last_probe_at_ms.map(|ts| ts >= cutoff).unwrap_or(false)
        && (st.total_probes > 0 || st.consecutive_failures > 0 || st.last_success_at_ms.is_some())
    {
        1
    } else {
        0
    }
}

pub fn is_provider_routable(st: &ProviderHealthState, now_ms: u64) -> bool {
    let eff = effective_circuit_state(st, now_ms);
    crate::fsm::enabled_circuit_operations(eff)
        .into_iter()
        .any(|o| o.op == crate::fsm::CircuitOp::RouteRequest && o.enabled)
}

/// Computes `(avg_latency_ms, sample_count)` over the past 10 minutes (`LATENCY_WINDOW_MS`).
pub fn rolling_10m_latency_stats(st: &ProviderHealthState, now_ms: u64) -> (Option<u64>, usize) {
    let cutoff = now_ms.saturating_sub(LATENCY_WINDOW_MS);
    let mut sum: u128 = 0;
    let mut count: usize = 0;
    for &(ts, lat) in &st.recent_latencies {
        if ts >= cutoff {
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
        match effective_circuit_state(h, now_ms) {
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
        match effective_circuit_state(h, now_ms) {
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

pub fn record_probe_success(
    st: &mut ProviderHealthState,
    now_ms: u64,
    latency_ms: u64,
    model: Option<&str>,
) {
    st.circuit = CircuitState::Healthy;
    st.consecutive_failures = 0;
    st.consecutive_successes = st.consecutive_successes.saturating_add(1);
    st.last_probe_at_ms = Some(now_ms);
    st.last_success_at_ms = Some(now_ms);
    st.last_latency_ms = Some(latency_ms);
    let cutoff = now_ms.saturating_sub(LATENCY_WINDOW_MS);
    st.recent_latencies.retain(|&(ts, _)| ts >= cutoff);
    st.recent_latencies.push((now_ms, latency_ms));
    if st.recent_latencies.len() > MAX_LATENCY_SAMPLES {
        let drain_n = st.recent_latencies.len() - MAX_LATENCY_SAMPLES;
        st.recent_latencies.drain(0..drain_n);
    }
    st.recent_outcomes.retain(|&(ts, _, _)| ts >= cutoff);
    st.recent_outcomes.push((now_ms, true, latency_ms));
    if st.recent_outcomes.len() > MAX_LATENCY_SAMPLES {
        let drain_n = st.recent_outcomes.len() - MAX_LATENCY_SAMPLES;
        st.recent_outcomes.drain(0..drain_n);
    }
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        st.last_model = Some(m.to_string());
    }
    st.last_error = None;
    st.cooldown_until_ms = None;
    st.total_probes = st.total_probes.saturating_add(1);
}

pub fn record_probe_failure(
    st: &mut ProviderHealthState,
    now_ms: u64,
    latency_ms: u64,
    model: Option<&str>,
    error: &str,
) {
    st.consecutive_failures = st.consecutive_failures.saturating_add(1);
    st.consecutive_successes = 0;
    st.last_probe_at_ms = Some(now_ms);
    st.last_failure_at_ms = Some(now_ms);
    st.last_latency_ms = Some(latency_ms);
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        st.last_model = Some(m.to_string());
    }
    st.last_error = Some(error.chars().take(240).collect());
    st.total_probes = st.total_probes.saturating_add(1);
    st.total_failures = st.total_failures.saturating_add(1);
    let cutoff = now_ms.saturating_sub(LATENCY_WINDOW_MS);
    st.recent_outcomes.retain(|&(ts, _, _)| ts >= cutoff);
    st.recent_outcomes.push((now_ms, false, latency_ms));
    if st.recent_outcomes.len() > MAX_LATENCY_SAMPLES {
        let drain_n = st.recent_outcomes.len() - MAX_LATENCY_SAMPLES;
        st.recent_outcomes.drain(0..drain_n);
    }

    if st.consecutive_failures >= FAILURE_THRESHOLD_OPEN {
        st.circuit = CircuitState::Open;
        let shift = (st.consecutive_failures - FAILURE_THRESHOLD_OPEN).min(4);
        let cooldown = BASE_COOLDOWN_MS.saturating_mul(1u64 << shift).min(MAX_COOLDOWN_MS);
        st.cooldown_until_ms = Some(now_ms.saturating_add(cooldown));
    } else {
        st.circuit = CircuitState::Degraded;
        st.cooldown_until_ms = None;
    }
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
    let mut push_if_valid = |pid: String, model: Option<String>, seen: &mut HashSet<String>| {
        let canon = canonical_provider_id(&pid).to_string();
        if canon.is_empty() || seen.contains(&canon) {
            return;
        }
        if !provider_pool.get(&canon).map(|e| e.enabled).unwrap_or(false) {
            return;
        }
        seen.insert(canon.clone());
        raw_candidates.push((canon, model));
    };

    // 1. Role explicit multi-level fallback_providers list
    if let Some(rc) = role_cfg {
        for item in &rc.fallback_providers {
            if let Some((pid, model)) = parse_fallback_entry(item) {
                push_if_valid(pid, model, &mut excluded);
            }
        }
        // 2. Role legacy single fallback_provider
        if let Some(fp) = rc.fallback_provider.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let fm = rc
                .fallback_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            push_if_valid(fp.to_string(), fm, &mut excluded);
        }
    }

    // 3. Global fallback_providers chain (explicitly configured only — NEVER auto-append
    //    unconfigured default or unrelated pool providers such as `rcc-anthropic`).
    for item in global_fallback_providers {
        if let Some((pid, model)) = parse_fallback_entry(item) {
            push_if_valid(pid, model, &mut excluded);
        }
    }
    let _ = (default_provider_id, default_model_id);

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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_pool_entry(id: &str, enabled: bool) -> ProviderPoolEntry {
        ProviderPoolEntry {
            id: id.into(),
            kind: "http".into(),
            label: Some(id.into()),
            enabled,
            protocol: Some("responses".into()),
            base_url: Some("http://127.0.0.1:4444".into()),
            api_key: None,
            profile: None,
            model: Some("m1".into()),
            models: vec!["m1".into()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
        }
    }

    #[test]
    fn circuit_breaker_opens_half_opens_and_recovers() {
        let mut h = ProviderHealthState::new("p1");
        assert_eq!(effective_circuit_state(&h, 1000), CircuitState::Unknown);
        assert!(is_provider_routable(&h, 1000));

        record_probe_failure(&mut h, 1000, 120, Some("m1"), "503");
        assert_eq!(effective_circuit_state(&h, 1000), CircuitState::Degraded);
        assert!(is_provider_routable(&h, 1000));

        record_probe_failure(&mut h, 2000, 120, Some("m1"), "503");
        assert_eq!(effective_circuit_state(&h, 2000), CircuitState::Degraded);

        record_probe_failure(&mut h, 3000, 120, Some("m1"), "503");
        assert_eq!(effective_circuit_state(&h, 3000), CircuitState::Open);
        assert!(!is_provider_routable(&h, 30_000));

        // After 60s cooldown, circuit enters HalfOpen and becomes routable for recovery probe
        assert_eq!(effective_circuit_state(&h, 64_000), CircuitState::HalfOpen);
        assert!(is_provider_routable(&h, 64_000));

        // Successful inference closes circuit back to Healthy
        record_probe_success(&mut h, 64_500, 85, Some("m1"));
        assert_eq!(effective_circuit_state(&h, 64_500), CircuitState::Healthy);
        assert_eq!(h.consecutive_failures, 0);
        assert!(h.last_error.is_none());

        // Outcomes older than 10 minutes (600_000ms) automatically expire back to Unknown
        assert_eq!(
            effective_circuit_state(&h, 64_500 + LATENCY_WINDOW_MS + 1),
            CircuitState::Unknown
        );
    }

    #[test]
    fn fallback_chain_never_invents_unconfigured_pool_providers() {
        let mut pool = BTreeMap::new();
        pool.insert("codex-oauth".into(), mk_pool_entry("codex-oauth", true));
        pool.insert("rcc-anthropic".into(), mk_pool_entry("rcc-anthropic", true));
        pool.insert("rcc-responses".into(), mk_pool_entry("rcc-responses", true));

        let defaults = BTreeMap::new();
        let health = BTreeMap::new();
        let chain = resolve_ordered_fallback_chain(
            "explicit",
            &["codex-oauth".into()],
            &defaults,
            &pool,
            &[],
            Some("rcc-responses"),
            Some("deepseek-v4.1-flash"),
            &health,
            10_000,
        );
        assert!(
            chain.is_empty(),
            "must NOT invent unconfigured fallbacks like rcc-anthropic or default provider"
        );
    }

    #[test]
    fn multi_level_fallback_chain_skips_open_circuit_and_preserves_order() {
        let mut pool = BTreeMap::new();
        pool.insert("p1".into(), mk_pool_entry("p1", true));
        pool.insert("p2".into(), mk_pool_entry("p2", true));
        pool.insert("p3".into(), mk_pool_entry("p3", true));
        pool.insert("p4".into(), mk_pool_entry("p4", false));

        let mut defaults = BTreeMap::new();
        defaults.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("p1".into()),
                fallback_providers: vec!["p2/model-b".into(), "p3/model-c".into()],
                ..Default::default()
            },
        );

        let mut health = BTreeMap::new();
        let mut h2 = ProviderHealthState::new("p2");
        record_probe_failure(&mut h2, 1000, 100, None, "down");
        record_probe_failure(&mut h2, 2000, 100, None, "down");
        record_probe_failure(&mut h2, 3000, 100, None, "down");
        health.insert("p2".into(), h2);

        let chain = resolve_ordered_fallback_chain(
            "worker",
            &["p1".into()],
            &defaults,
            &pool,
            &[],
            Some("p1"),
            None,
            &health,
            10_000,
        );
        // p3 is healthy so it comes first; p2 is circuit-open so it moves to the back; p4 is disabled
        assert_eq!(
            chain,
            vec![
                ("p3".to_string(), Some("model-c".to_string())),
                ("p2".to_string(), Some("model-b".to_string())),
            ]
        );
    }

    #[test]
    fn pool_health_tier_requires_majority_impaired_and_tolerates_normal_probe_latency() {
        let enabled: Vec<String> = ["p1", "p2", "p3", "p4", "p5"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut map = BTreeMap::new();
        for (pid, lat) in [("p1", 15_000u64), ("p2", 40_000), ("p3", 1_300), ("p4", 10_200)] {
            let mut h = ProviderHealthState::new(pid);
            record_probe_success(&mut h, 10_000, lat, None);
            map.insert(pid.to_string(), h);
        }
        // One unused backup provider degraded (1 of 5) must NOT throttle the entire pool
        let mut h5 = ProviderHealthState::new("p5");
        record_probe_failure(&mut h5, 10_000, 25_000, None, "timeout");
        map.insert("p5".to_string(), h5);
        assert_eq!(
            evaluate_pool_health_tier(&enabled, &map, 10_000),
            ProviderPoolHealthTier::Healthy
        );

        // Two more providers impaired: p1 fails, p2 has 3 consecutive slow samples (>=45s avg in 10m)
        record_probe_failure(map.get_mut("p1").unwrap(), 11_000, 5_000, None, "502");
        // Single slow sample (50s) on p2 must NOT mark p2 latency-degraded yet (needs >= 3 samples with 10m avg >= 45s)
        record_probe_success(map.get_mut("p2").unwrap(), 11_000, 50_000, None);
        assert_eq!(
            evaluate_pool_health_tier(&enabled, &map, 11_000),
            ProviderPoolHealthTier::Healthy
        );
        // Sustained slow samples over the 10-minute window raise p2's 10m rolling avg >= 45s -> 3 of 5 impaired -> Degraded
        record_probe_success(map.get_mut("p2").unwrap(), 12_000, 55_000, None);
        record_probe_success(map.get_mut("p2").unwrap(), 13_000, 60_000, None);
        assert_eq!(
            evaluate_pool_health_tier(&enabled, &map, 13_000),
            ProviderPoolHealthTier::Degraded
        );

        // Role-scoped check: if explicit role uses p3 (healthy 1.3s), impaired worker/auditor providers
        // must NOT degrade the explicit role!
        let mut pool = BTreeMap::new();
        for pid in &enabled {
            pool.insert(pid.clone(), mk_pool_entry(pid, true));
        }
        let mut defaults = BTreeMap::new();
        defaults.insert(
            "explicit".into(),
            SubagentDefaultConfig {
                provider: Some("p3".into()),
                ..Default::default()
            },
        );
        defaults.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("p1".into()),
                fallback_providers: vec!["p2".into()],
                ..Default::default()
            },
        );
        assert_eq!(
            evaluate_role_health_tier("explicit", &defaults, &pool, &[], Some("p3"), None, &map, 13_000),
            ProviderPoolHealthTier::Healthy
        );
        assert_eq!(
            evaluate_role_health_tier("worker", &defaults, &pool, &[], None, None, &map, 13_000),
            ProviderPoolHealthTier::Degraded
        );

        // All 5 circuit-open -> Outage
        for pid in &enabled {
            let h = map.get_mut(pid).unwrap();
            for t in 0..3 {
                record_probe_failure(h, 20_000 + t * 100, 5_000, None, "down");
            }
        }
        assert_eq!(
            evaluate_pool_health_tier(&enabled, &map, 21_000),
            ProviderPoolHealthTier::Outage
        );
    }
}
