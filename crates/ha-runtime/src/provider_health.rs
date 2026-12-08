use crate::cluster::now_epoch_ms;
use crate::codex_oauth::ProviderProbeReq;
use crate::KernelRuntime;
use ha_config::canonical_provider_id;
use ha_operators::provider_health_op::{
    effective_circuit_state, evaluate_pool_health_tier, evaluate_role_health_tier,
    is_provider_routable, record_probe_failure, record_probe_success,
    resolve_ordered_fallback_chain, rolling_10m_latency_stats, should_background_probe_provider,
    CircuitState, ProviderHealthState, ProviderPoolHealthTier,
};
use ha_types::{ModelEndpointConfig, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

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

    pub fn is_provider_circuit_open(&self, provider_id: &str) -> bool {
        let canon = canonical_provider_id(provider_id);
        let now = now_epoch_ms();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.provider_health
            .get(canon)
            .map(|h| !is_provider_routable(h, now))
            .unwrap_or(false)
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
                if h.total_probes > 0 && h.last_success_at_ms.is_none() {
                    return false;
                }
            }
        }
        true
    }

    /// Picks the best currently routable default provider (preferring configured default,
    /// then `rcc-responses`, then any enabled routable HTTP/RCC provider).
    pub fn resolve_first_routable_default_provider(&self) -> Option<ha_config::ProviderPoolEntry> {
        let (default_pid, pool_entries): (Option<String>, Vec<ha_config::ProviderPoolEntry>) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            (
                st.default_provider_id.clone(),
                st.provider_pool.values().cloned().collect(),
            )
        };
        if let Some(dp) = default_pid.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let canon = canonical_provider_id(dp);
            if self.is_provider_auth_and_probe_routable(canon) {
                if let Some(e) = pool_entries.iter().find(|e| e.id == canon) {
                    return Some(e.clone());
                }
            }
        }
        if self.is_provider_auth_and_probe_routable("rcc-responses") {
            if let Some(e) = pool_entries.iter().find(|e| e.id == "rcc-responses") {
                return Some(e.clone());
            }
        }
        if let Some(e) = pool_entries
            .iter()
            .find(|e| e.kind == "http" && self.is_provider_auth_and_probe_routable(&e.id))
        {
            return Some(e.clone());
        }
        pool_entries
            .into_iter()
            .find(|e| self.is_provider_auth_and_probe_routable(&e.id))
    }

    /// Enforces the Probe-Pass & Auth Gate before any routing config (`defaultProvider` /
    /// `subagentDefaults`) is allowed to take effect. Unspecified roles remain empty and
    /// automatically inherit the system default provider/model.
    pub async fn validate_provider_routing_with_probe(
        self: &Arc<Self>,
        default_provider: Option<&str>,
        subagent_defaults: &BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<(), crate::KernelError> {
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

        for pid in target_pids {
            let entry = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.provider_pool.get(&pid).cloned()
            }
            .ok_or_else(|| {
                crate::KernelError::Invalid(format!(
                    "路由 Provider `{pid}` 不在当前节点的 Provider Pool 中，无法生效。"
                ))
            })?;
            if !entry.enabled {
                return Err(crate::KernelError::Invalid(format!(
                    "路由 Provider `{pid}` 已停用，请先启用并通过 Probe 后再设为路由目标。"
                )));
            }
            if entry.kind == "codex-oauth" && self.load_codex_oauth_token(&entry.id).is_none() {
                return Err(crate::KernelError::Invalid(format!(
                    "路由 Provider `{pid}` (Codex OAuth / ChatGPT) 尚未完成认证，禁止生效；请先完成 OAuth 授权或改用 RCC。"
                )));
            }
            if self.config.provider_mode != "fake" {
                let health = self
                    .probe_provider_health_now(&pid)
                    .await
                    .map_err(crate::KernelError::Invalid)?;
                if health.last_success_at_ms.is_none() || health.consecutive_failures > 0 {
                    let err_detail = health
                        .last_error
                        .as_deref()
                        .unwrap_or("probe failed");
                    return Err(crate::KernelError::Invalid(format!(
                        "路由 Provider `{pid}` 未通过 Probe 检测（{err_detail}），路由配置已拦截且未生效。"
                    )));
                }
            }
        }
        Ok(())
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
            model: entry.model.clone().or_else(|| entry.models.first().cloned()),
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

    /// Anti-ban background probe: skips providers still in `Open` cooldown and recently-probed
    /// healthy providers; during a global `Outage`, probes at most 1 canary provider per tick.
    pub async fn probe_background_providers_health(self: &Arc<Self>) -> Vec<ProviderHealthState> {
        let now = now_epoch_ms();
        let tier = self.provider_pool_health_tier();
        let due_ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut list: Vec<String> = st
                .provider_pool
                .values()
                .filter(|e| e.enabled)
                .filter(|e| should_background_probe_provider(st.provider_health.get(&e.id), now))
                .map(|e| e.id.clone())
                .collect();
            if tier == ProviderPoolHealthTier::Outage && list.len() > 1 {
                // Single canary probe during full outage to avoid rate-limit bans across all accounts.
                list.truncate(1);
            }
            list
        };
        let mut results = Vec::with_capacity(due_ids.len());
        let mut any_recovered = false;
        for pid in due_ids {
            if let Ok(state) = self.probe_provider_health_now(&pid).await {
                if state.circuit == CircuitState::Healthy {
                    any_recovered = true;
                }
                results.push(state);
            }
        }
        if any_recovered {
            self.drain_queue();
        }
        results
    }

    /// Probes all enabled providers in parallel (bounded) using real minimal prompts (manual UI trigger).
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
            let eff_circuit = effective_circuit_state(&h, now);
            let oauth_unauthed =
                entry.kind == "codex-oauth" && self.load_codex_oauth_token(&entry.id).is_none();
            let probe_never_passed = self.config.provider_mode != "fake"
                && h.total_probes > 0
                && h.last_success_at_ms.is_none();
            let routable = entry.enabled
                && !oauth_unauthed
                && !probe_never_passed
                && eff_circuit != CircuitState::Open;
            let (avg_10m_ms, samples_10m) = rolling_10m_latency_stats(&h, now);
            providers_out.push(json!({
                "providerId": pid,
                "label": entry.label.as_deref().unwrap_or(pid),
                "kind": entry.kind,
                "enabled": entry.enabled,
                "model": entry.model.as_deref().or_else(|| entry.models.first().map(String::as_str)),
                "circuit": eff_circuit,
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

        let pool_tier = self.provider_pool_health_tier();
        json!({
            "ok": true,
            "poolHealthTier": pool_tier,
            "roleHealthTiers": role_tiers,
            "outageGatePaused": pool_tier == ProviderPoolHealthTier::Outage,
            "probeEnabled": self.config.provider_probe_enabled && self.config.provider_mode != "fake",
            "probeIntervalSecs": self.config.provider_probe_interval_secs,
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
        if snap
            .agent_key
            .as_deref()
            .map(|k| k.starts_with("design:"))
            .unwrap_or(false)
        {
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
            if let Ok((ep, pid, key_id)) = self.resolve_live_endpoint_with_meta_for_task(&alt_snap).await {
                return Ok(Some((ep, pid, key_id)));
            }
        }
        Ok(None)
    }

    pub(crate) fn spawn_provider_health_probe_loop(self: &Arc<Self>) {
        if !self.config.provider_probe_enabled || self.config.provider_mode == "fake" {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            // Brief startup delay so daemon HTTP & OAuth tokens settle first
            tokio::time::sleep(Duration::from_secs(12)).await;
            let mut outage_backoff_step: u32 = 0;
            loop {
                let _ = rt.probe_background_providers_health().await;
                let base_secs = rt.config.provider_probe_interval_secs.max(60);
                let tier = rt.provider_pool_health_tier();
                let interval_secs = match tier {
                    ProviderPoolHealthTier::Outage => {
                        let shift = outage_backoff_step.min(3);
                        outage_backoff_step = outage_backoff_step.saturating_add(1);
                        base_secs.saturating_mul(1u64 << shift).min(600)
                    }
                    ProviderPoolHealthTier::Degraded => {
                        outage_backoff_step = 0;
                        base_secs.saturating_mul(2).min(300)
                    }
                    ProviderPoolHealthTier::Healthy => {
                        outage_backoff_step = 0;
                        if rt.power_mode_config().enabled {
                            base_secs.saturating_mul(3).min(360)
                        } else {
                            base_secs.max(120)
                        }
                    }
                };
                tokio::time::sleep(Duration::from_secs(interval_secs)).await;
            }
        });
    }
}
