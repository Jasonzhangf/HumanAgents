use crate::cluster::now_epoch_ms;
use crate::codex_oauth::ProviderProbeReq;
use crate::KernelRuntime;
use ha_config::canonical_provider_id;
use ha_operators::provider_health_op::{
    effective_circuit_state, evaluate_pool_health_tier, evaluate_role_health_tier,
    is_provider_routable, record_probe_failure, record_probe_success,
    resolve_ordered_fallback_chain, rolling_10m_latency_stats, select_default_provider,
    try_is_provider_routable, DefaultProviderCandidateFact, ProviderHealthState,
    ProviderPoolHealthTier,
};
use ha_types::{ModelEndpointConfig, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

fn is_non_chat_probe_model(m: &str) -> bool {
    let low = m.trim().to_ascii_lowercase();
    low.starts_with("tts-")
        || low.starts_with("whisper-")
        || low.starts_with("dall-e-")
        || low.starts_with("gpt-image-")
        || low.starts_with("text-embedding-")
        || low.starts_with("embedding-")
        || low.starts_with("omni-moderation-")
        || low.starts_with("text-moderation-")
        || low.starts_with("sora-")
        || low.starts_with("babbage-")
        || low.starts_with("davinci-")
        || low.contains("-realtime-")
        || low.contains("-audio-")
        || low.contains("-transcribe")
}

fn pick_probe_model_for_entry(entry: &ha_config::ProviderPoolEntry) -> Option<String> {
    if let Some(m) = entry
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_non_chat_probe_model(s))
    {
        return Some(m.to_string());
    }
    entry
        .models
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty() && !is_non_chat_probe_model(s))
        .map(ToString::to_string)
        .or_else(|| entry.model.clone())
        .or_else(|| entry.models.first().cloned())
}

impl KernelRuntime {
    pub fn record_provider_outcome(
        &self,
        provider_id: &str,
        ok: bool,
        latency_ms: u64,
        model: Option<&str>,
        error: Option<&str>,
    ) -> ProviderHealthState {
        let canon = canonical_provider_id(provider_id).to_string();
        let now = now_epoch_ms();
        let updated = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let entry = st
                .provider_health
                .entry(canon.clone())
                .or_insert_with(|| ProviderHealthState::new(&canon));
            if ok {
                record_probe_success(entry, now, latency_ms, model);
            } else {
                record_probe_failure(
                    entry,
                    now,
                    latency_ms,
                    model,
                    error.unwrap_or("provider request failed"),
                );
            }
            entry.clone()
        };
        self.broadcast_update(
            "provider.health",
            json!({
                "providerId": updated.provider_id,
                "health": updated,
            }),
        );
        updated
    }

    pub fn record_provider_failover_event(&self, from_provider_id: &str) {
        let canon = canonical_provider_id(from_provider_id).to_string();
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let entry = st
            .provider_health
            .entry(canon.clone())
            .or_insert_with(|| ProviderHealthState::new(&canon));
        entry.failover_count = entry.failover_count.saturating_add(1);
    }

    pub(crate) fn is_provider_circuit_open_in_state(
        st: &crate::RuntimeState,
        provider_id: &str,
    ) -> bool {
        let canon = canonical_provider_id(provider_id);
        let now = now_epoch_ms();
        st.provider_health
            .get(canon)
            .map(|h| !is_provider_routable(h, now))
            .unwrap_or(false)
    }

    pub fn is_provider_circuit_open(&self, provider_id: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        Self::is_provider_circuit_open_in_state(&st, provider_id)
    }

    /// Global provider pool health tier (`Healthy` / `Degraded` / `Outage`).
    /// Always `Healthy` when no real providers are probed (e.g., `fake` test mode with empty health map).
    pub fn provider_pool_health_tier(&self) -> ProviderPoolHealthTier {
        let now = now_epoch_ms();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let enabled_ids: Vec<String> = st
            .provider_pool
            .values()
            .filter(|e| e.enabled)
            .map(|e| e.id.clone())
            .collect();
        evaluate_pool_health_tier(&enabled_ids, &st.provider_health, now)
    }

    /// Role-scoped provider health tier (`Healthy` / `Degraded` / `Outage`):
    /// evaluates ONLY the effective candidate providers (primary + fallbacks) for `role`.
    /// An impaired provider in another role (or one with a healthy fallback remaining) does not degrade this role.
    pub fn role_health_tier(&self, role: &str) -> ProviderPoolHealthTier {
        let now = now_epoch_ms();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        evaluate_role_health_tier(
            role,
            &st.subagent_defaults,
            &st.provider_pool,
            &self.config.global_fallback_providers,
            st.default_provider_id.as_deref(),
            st.default_model_id.as_deref(),
            &st.provider_health,
            now,
        )
    }

    /// Returns `true` iff the provider exists, is enabled, has valid credentials
    /// (specifically blocking unauthenticated `codex-oauth` / ChatGPT providers),
    /// and has not failed probe / opened its circuit breaker.
    pub fn is_provider_auth_and_probe_routable(&self, provider_id: &str) -> bool {
        let canon = canonical_provider_id(provider_id);
        let (entry_opt, health_opt) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            (
                st.provider_pool.get(canon).cloned(),
                st.provider_health.get(canon).cloned(),
            )
        };
        let Some(entry) = entry_opt else {
            return false;
        };
        if !entry.enabled {
            return false;
        }
        if entry.kind == "codex-oauth" && self.load_codex_oauth_token(&entry.id).is_none() {
            return false;
        }
        if self.config.provider_mode != "fake" {
            if let Some(h) = health_opt {
                let now = now_epoch_ms();
                if !is_provider_routable(&h, now) {
                    return false;
                }
            }
        }
        true
    }

    /// Picks the best currently routable default provider using the static
    /// `DEFAULT_PROVIDER_SELECTION_TABLE` evaluated by `appsdk_table_engine`.
    pub fn resolve_first_routable_default_provider(&self) -> Option<ha_config::ProviderPoolEntry> {
        let (default_pid, pool_entries): (Option<String>, Vec<ha_config::ProviderPoolEntry>) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            (
                st.default_provider_id.clone(),
                st.provider_pool.values().cloned().collect(),
            )
        };
        let configured_default = default_pid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(canonical_provider_id);
        let facts: Vec<DefaultProviderCandidateFact> = pool_entries
            .iter()
            .map(|e| DefaultProviderCandidateFact {
                provider_id: e.id.clone(),
                kind: e.kind.clone(),
                is_configured_default: configured_default == Some(e.id.as_str()),
                routable: self.is_provider_auth_and_probe_routable(&e.id),
            })
            .collect();
        let selected_id = select_default_provider(&facts)
            .expect("DEFAULT_PROVIDER_SELECTION_TABLE evaluation failed")?;
        pool_entries.into_iter().find(|e| e.id == selected_id)
    }

    /// Validates routing config (`defaultProvider` / `subagentDefaults`) structure and returns
    /// non-blocking cached health warnings learned from real traffic (`record_provider_outcome`).
    /// Probes are strictly manual-only (triggered only by explicit user UI clicks), never on save.
    pub async fn validate_provider_routing_with_probe(
        self: &Arc<Self>,
        default_provider: Option<&str>,
        subagent_defaults: &BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<Vec<String>, crate::KernelError> {
        let mut target_pids: Vec<String> = Vec::new();
        let mut push_pid = |raw: Option<&str>| {
            if let Some(p) = raw.map(str::trim).filter(|s| !s.is_empty()) {
                let canon = canonical_provider_id(p).to_string();
                if !target_pids.contains(&canon) {
                    target_pids.push(canon);
                }
            }
        };
        push_pid(default_provider);
        for cfg in subagent_defaults.values() {
            push_pid(cfg.provider.as_deref());
            push_pid(cfg.fallback_provider.as_deref());
            for fb in &cfg.fallback_providers {
                push_pid(Some(fb.as_str()));
            }
        }

        let mut warnings: Vec<String> = Vec::new();
        let now = now_epoch_ms();
        for pid in target_pids {
            let (entry, health_opt) = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                (
                    st.provider_pool.get(&pid).cloned(),
                    st.provider_health.get(&pid).cloned(),
                )
            };
            let entry = entry.ok_or_else(|| {
                crate::KernelError::Invalid(format!(
                    "路由 Provider `{pid}` 不在当前节点的 Provider Pool 中，无法生效。"
                ))
            })?;
            if !entry.enabled {
                return Err(crate::KernelError::Invalid(format!(
                    "路由 Provider `{pid}` 已停用，请先启用后再设为路由目标。"
                )));
            }
            if entry.kind == "codex-oauth" && self.load_codex_oauth_token(&entry.id).is_none() {
                return Err(crate::KernelError::Invalid(format!(
                    "路由 Provider `{pid}` (Codex OAuth / ChatGPT) 尚未完成认证，禁止生效；请先完成 OAuth 授权或改用其他可用 Provider。"
                )));
            }
            if let Some(health) = health_opt {
                let circuit_open = matches!(
                    effective_circuit_state(&health, now),
                    Ok(ha_operators::provider_health_op::CircuitState::Open)
                );
                if health.consecutive_failures > 0 || circuit_open {
                    let detail = health
                        .last_error
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("最近探针或调用失败");
                    warnings.push(format!(
                        "Provider `{pid}` 当前健康检查存在异常（{detail}），已保存但建议检查或配置可用备用节点。"
                    ));
                }
            }
        }
        Ok(warnings)
    }

    /// Executes a real minimal 1-message prompt probe (`"Reply with OK only."`) against
    /// a configured provider in `provider_pool` and updates its circuit-breaker state.
    pub async fn probe_provider_health_now(
        self: &Arc<Self>,
        provider_id: &str,
    ) -> Result<ProviderHealthState, String> {
        let canon = canonical_provider_id(provider_id).to_string();
        let entry = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.get(&canon).cloned()
        }
        .ok_or_else(|| format!("provider `{canon}` not found in provider pool"))?;

        let probe_req = ProviderProbeReq {
            id: Some(entry.id.clone()),
            kind: entry.kind.clone(),
            protocol: entry.protocol.clone(),
            base_url: entry.base_url.clone(),
            api_key: entry.api_key.clone(),
            model: pick_probe_model_for_entry(&entry),
            headers: entry.headers.clone(),
        };

        let started = std::time::Instant::now();
        match self.probe_provider(&probe_req).await {
            Ok(v) => {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let latency_ms = v
                    .get("latencyMs")
                    .and_then(|x| x.as_u64())
                    .unwrap_or_else(|| started.elapsed().as_millis() as u64);
                let model = v.get("model").and_then(|x| x.as_str());
                let err = v.get("error").and_then(|x| x.as_str());
                Ok(self.record_provider_outcome(&canon, ok, latency_ms, model, err))
            }
            Err(e) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                Ok(self.record_provider_outcome(
                    &canon,
                    false,
                    latency_ms,
                    entry.model.as_deref(),
                    Some(&e.to_string()),
                ))
            }
        }
    }

    /// Probes all enabled providers in parallel (bounded) using real minimal prompts (manual UI trigger only).
    pub async fn probe_all_providers_health(self: &Arc<Self>) -> Vec<ProviderHealthState> {
        let ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.provider_pool
                .values()
                .filter(|e| e.enabled)
                .map(|e| e.id.clone())
                .collect()
        };
        let mut handles = Vec::with_capacity(ids.len());
        for pid in ids {
            let rt = Arc::clone(self);
            handles.push(tokio::spawn(async move {
                rt.probe_provider_health_now(&pid).await.ok()
            }));
        }
        let mut results = Vec::new();
        for h in handles {
            if let Ok(Some(state)) = h.await {
                results.push(state);
            }
        }
        results
    }

    pub fn get_provider_health_report(&self) -> Value {
        let now = now_epoch_ms();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut providers_out = Vec::new();
        for (pid, entry) in &st.provider_pool {
            let h = st
                .provider_health
                .get(pid)
                .cloned()
                .unwrap_or_else(|| ProviderHealthState::new(pid));
            let oauth_unauthed =
                entry.kind == "codex-oauth" && self.load_codex_oauth_token(&entry.id).is_none();
            let (circuit_json, circuit_error, circuit_routable) = match effective_circuit_state(&h, now)
                .and_then(|eff| try_is_provider_routable(&h, now).map(|can_route| (eff, can_route)))
            {
                Ok((eff_circuit, can_route)) => (json!(eff_circuit), Value::Null, can_route),
                Err(err) => (Value::Null, json!(err), false),
            };
            let routable = entry.enabled && !oauth_unauthed && circuit_routable;
            let (avg_10m_ms, samples_10m) = rolling_10m_latency_stats(&h, now);
            providers_out.push(json!({
                "providerId": pid,
                "label": entry.label.as_deref().unwrap_or(pid),
                "kind": entry.kind,
                "enabled": entry.enabled,
                "model": entry.model.as_deref().or_else(|| entry.models.first().map(String::as_str)),
                "circuit": circuit_json,
                "circuitError": circuit_error,
                "routable": routable,
                "consecutiveFailures": h.consecutive_failures,
                "consecutiveSuccesses": h.consecutive_successes,
                "lastProbeAtMs": h.last_probe_at_ms,
                "lastSuccessAtMs": h.last_success_at_ms,
                "lastFailureAtMs": h.last_failure_at_ms,
                "lastLatencyMs": h.last_latency_ms,
                "avgLatency10mMs": avg_10m_ms,
                "samples10m": samples_10m,
                "lastModel": h.last_model,
                "lastError": h.last_error,
                "cooldownUntilMs": h.cooldown_until_ms,
                "totalProbes": h.total_probes,
                "totalFailures": h.total_failures,
                "failoverCount": h.failover_count,
            }));
        }

        let mut role_chains: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut role_tiers: BTreeMap<String, ProviderPoolHealthTier> = BTreeMap::new();
        for role in ["ceo", "explicit", "implicit", "planner", "worker", "reviewer", "auditor", "memory"] {
            let chain = resolve_ordered_fallback_chain(
                role,
                &[],
                &st.subagent_defaults,
                &st.provider_pool,
                &self.config.global_fallback_providers,
                st.default_provider_id.as_deref(),
                st.default_model_id.as_deref(),
                &st.provider_health,
                now,
            );
            role_chains.insert(
                role.to_string(),
                chain
                    .into_iter()
                    .map(|(p, m)| match m {
                        Some(mm) => format!("{p}/{mm}"),
                        None => p,
                    })
                    .collect(),
            );
            role_tiers.insert(
                role.to_string(),
                evaluate_role_health_tier(
                    role,
                    &st.subagent_defaults,
                    &st.provider_pool,
                    &self.config.global_fallback_providers,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                    &st.provider_health,
                    now,
                ),
            );
        }

        let enabled_ids: Vec<String> = st
            .provider_pool
            .values()
            .filter(|e| e.enabled)
            .map(|e| e.id.clone())
            .collect();
        let pool_tier = evaluate_pool_health_tier(&enabled_ids, &st.provider_health, now);
        drop(st);
        json!({
            "ok": true,
            "poolHealthTier": pool_tier,
            "roleHealthTiers": role_tiers,
            "outageGatePaused": false,
            "probeEnabled": false,
            "probeIntervalSecs": 0,
            "globalFallbackProviders": self.config.global_fallback_providers,
            "providers": providers_out,
            "roleFallbackChains": role_chains,
        })
    }

    /// Resolves the next healthy fallback endpoint from the ordered multi-level backup chain,
    /// skipping every provider already in `exclude_providers`.
    pub async fn resolve_next_healthy_fallback_endpoint(
        &self,
        snap: &TaskSnapshot,
        exclude_providers: &[String],
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        if snap.is_design_member() {
            return Ok(None);
        }
        let role_key = ha_operators::provider_routing_op::role_routing_key_for_task(snap);
        let now = now_epoch_ms();
        let chain = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            resolve_ordered_fallback_chain(
                role_key,
                exclude_providers,
                &st.subagent_defaults,
                &st.provider_pool,
                &self.config.global_fallback_providers,
                st.default_provider_id.as_deref(),
                st.default_model_id.as_deref(),
                &st.provider_health,
                now,
            )
        };
        for (fb_provider, fb_model) in chain {
            if !self.is_provider_auth_and_probe_routable(&fb_provider) {
                continue;
            }
            let mut alt_snap = snap.clone();
            alt_snap.subagent_role = None;
            alt_snap.provider_id = Some(fb_provider.clone());
            alt_snap.model_override = fb_model;
            match self.resolve_live_endpoint_with_meta_for_task(&alt_snap).await {
                Ok((ep, pid, key_id)) => return Ok(Some((ep, pid, key_id))),
                Err(error) => {
                    eprintln!("provider fallback endpoint {fb_provider} could not resolve: {error}");
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod rwlock_deadlock_regression_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn get_provider_health_report_never_deadlocks_under_concurrent_state_writer() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-health-rwlock-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let stop = Arc::new(AtomicBool::new(false));

        let rt_w = Arc::clone(&rt);
        let stop_w = Arc::clone(&stop);
        let writer = std::thread::spawn(move || {
            while !stop_w.load(Ordering::Relaxed) {
                let _guard = rt_w.write_state();
                std::thread::yield_now();
            }
        });

        let rt_r = Arc::clone(&rt);
        let reader = tokio::task::spawn_blocking(move || {
            for _ in 0..200 {
                let report = rt_r.get_provider_health_report();
                assert_eq!(report["ok"], true);
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(5), reader)
            .await
            .expect("get_provider_health_report deadlocked under concurrent state writer")
            .unwrap();
        stop.store(true, Ordering::Relaxed);
        let _ = writer.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resolve_first_routable_default_provider_uses_static_table_and_keeps_rcc_recoverable() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-default-select-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("http".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);

        let mk_entry = |id: &str, kind: &str| ha_config::ProviderPoolEntry {
            id: id.into(),
            kind: kind.into(),
            label: Some(id.into()),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: Some("http://127.0.0.1:4444".into()),
            api_key: None,
            profile: None,
            model: Some("gpt-5.4".into()),
            models: vec!["gpt-5.4".into()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
        };

        {
            let mut st = rt.write_state();
            st.default_provider_id = None;
            st.provider_pool.clear();
            st.provider_pool.insert("alt-http".into(), mk_entry("alt-http", "http"));
            st.provider_pool
                .insert("rcc-responses".into(), mk_entry("rcc-responses", "http"));
            st.provider_pool.insert("agy-local".into(), mk_entry("agy-local", "agy"));
        }

        // Without explicit default, table picks rcc-responses ahead of generic http
        assert_eq!(
            rt.resolve_first_routable_default_provider()
                .map(|e| e.id),
            Some("rcc-responses".to_string())
        );

        // Single transient RCC timeout leaves rcc-responses Degraded (still routable, NOT hard-banned)
        rt.record_provider_outcome("rcc-responses", false, 30_000, Some("gpt-5.4"), Some("timeout"));
        assert_eq!(
            rt.resolve_first_routable_default_provider()
                .map(|e| e.id),
            Some("rcc-responses".to_string())
        );

        // After 3 consecutive failures, circuit opens -> table falls through to alt-http
        rt.record_provider_outcome("rcc-responses", false, 30_000, Some("gpt-5.4"), Some("timeout"));
        rt.record_provider_outcome("rcc-responses", false, 30_000, Some("gpt-5.4"), Some("timeout"));
        assert_eq!(
            rt.resolve_first_routable_default_provider()
                .map(|e| e.id),
            Some("alt-http".to_string())
        );

        // Explicit configured default takes priority 1 when routable
        {
            let mut st = rt.write_state();
            st.default_provider_id = Some("agy-local".into());
        }
        assert_eq!(
            rt.resolve_first_routable_default_provider()
                .map(|e| e.id),
            Some("agy-local".to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
