use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const FAILURE_THRESHOLD_OPEN: u32 = 3;
pub const BASE_COOLDOWN_MS: u64 = 60_000;
pub const MAX_COOLDOWN_MS: u64 = 600_000;
pub const DEGRADED_LATENCY_MS: u64 = 45_000;
pub const HEALTHY_PROBE_MIN_INTERVAL_MS: u64 = 180_000;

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
}

impl ProviderHealthState {
    pub fn new(provider_id: &str) -> Self {
        Self {
            provider_id: canonical_provider_id(provider_id).to_string(),
            ..Default::default()
        }
    }
}

pub fn effective_circuit_state(st: &ProviderHealthState, now_ms: u64) -> CircuitState {
    if st.circuit == CircuitState::Open {
        if let Some(until) = st.cooldown_until_ms {
            if now_ms >= until {
                return CircuitState::HalfOpen;
            }
        }
    }
    st.circuit
}

pub fn is_provider_routable(st: &ProviderHealthState, now_ms: u64) -> bool {
    effective_circuit_state(st, now_ms) != CircuitState::Open
}

/// Anti-ban background probe gate:
/// - Never probe a provider whose circuit is still `Open` (respects exponential cooldown 60s..600s).
/// - Avoid redundant probes on already-healthy providers probed within `HEALTHY_PROBE_MIN_INTERVAL_MS`.
pub fn should_background_probe_provider(st: Option<&ProviderHealthState>, now_ms: u64) -> bool {
    let Some(h) = st else {
        return true;
    };
    let eff = effective_circuit_state(h, now_ms);
    if eff == CircuitState::Open {
        return false;
    }
    if eff == CircuitState::Healthy {
        if let Some(last) = h.last_probe_at_ms {
            if now_ms.saturating_sub(last) < HEALTHY_PROBE_MIN_INTERVAL_MS {
                return false;
            }
        }
    }
    true
}

/// Evaluates global provider pool health tier across all enabled providers:
/// - `Outage`: at least one enabled provider has been probed AND ALL enabled providers are circuit-open.
/// - `Degraded`: at least half of probed enabled providers are Open/Degraded/HalfOpen OR have severe latency (`>= 45s`).
/// - `Healthy`: majority of probed enabled providers are healthy with normal latency.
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
        if h.total_probes == 0 && h.consecutive_failures == 0 && h.last_success_at_ms.is_none() {
            continue;
        }
        probed_count += 1;
        match effective_circuit_state(h, now_ms) {
            CircuitState::Open => open_count += 1,
            CircuitState::Degraded | CircuitState::HalfOpen => degraded_count += 1,
            CircuitState::Healthy => {
                if h.last_latency_ms.unwrap_or(0) >= DEGRADED_LATENCY_MS {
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

    // 3. Global fallback_providers chain
    for item in global_fallback_providers {
        if let Some((pid, model)) = parse_fallback_entry(item) {
            push_if_valid(pid, model, &mut excluded);
        }
    }

    // 4. Global default provider
    if let Some(dp) = default_provider_id.map(str::trim).filter(|s| !s.is_empty()) {
        push_if_valid(dp.to_string(), default_model_id.map(ToString::to_string), &mut excluded);
    }

    // 5. Remaining enabled providers in pool as last-resort backups
    for (pid, entry) in provider_pool {
        if entry.enabled {
            push_if_valid(pid.clone(), None, &mut excluded);
        }
    }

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

        // Successful probe closes circuit back to Healthy
        record_probe_success(&mut h, 64_500, 85, Some("m1"));
        assert_eq!(effective_circuit_state(&h, 64_500), CircuitState::Healthy);
        assert_eq!(h.consecutive_failures, 0);
        assert!(h.last_error.is_none());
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

        // Two more providers impaired (3 of 5 >= half) -> Degraded
        record_probe_failure(map.get_mut("p1").unwrap(), 11_000, 5_000, None, "502");
        record_probe_success(map.get_mut("p2").unwrap(), 11_000, 50_000, None);
        assert_eq!(
            evaluate_pool_health_tier(&enabled, &map, 11_000),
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
