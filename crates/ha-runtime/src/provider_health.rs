use crate::cluster::now_epoch_ms;
use crate::codex_oauth::ProviderProbeReq;
use crate::turn_loop::stream::{ModelCallPurpose, ModelGatewayCall};
use crate::KernelRuntime;
use ha_config::canonical_provider_id;
use ha_operators::provider_health_op::{
    effective_circuit_state, is_provider_routable, record_probe_failure, record_probe_success,
    resolve_ordered_fallback_chain, CircuitState, ProviderHealthState,
};
use ha_types::{ModelEndpointConfig, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Typed probe result. `json` is the API projection rendered once at the HTTP boundary;
/// `health` is the state the unified model gateway recorded while running the probe. Callers must
/// treat it as read-only — no code may re-record an outcome for a probe.
pub(crate) struct ProviderProbeOutcome {
    pub(crate) json: Value,
    pub(crate) health: Option<ProviderHealthState>,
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

    pub fn is_provider_circuit_open(&self, provider_id: &str) -> bool {
        let canon = canonical_provider_id(provider_id);
        let now = now_epoch_ms();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.provider_health
            .get(canon)
            .map(|h| !is_provider_routable(h, now))
            .unwrap_or(false)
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

    /// HTTP/draft-facing probe entry: probes a provider draft through the unified model gateway and
    /// serializes the result for the API boundary.
    ///
    /// Draft providers that are not yet in `provider_pool` are gated and accounted exactly like pool
    /// providers, because the probe runs inside `invoke_model_gateway`.
    pub async fn probe_provider(
        self: &Arc<Self>,
        req: &ProviderProbeReq,
    ) -> Result<Value, crate::KernelError> {
        Ok(self.run_provider_probe(req).await?.json)
    }

    /// Runs the single provider-health probe (`"Reply with OK only."`) for `req`.
    ///
    /// This is the **only** probe execution path: the inference goes through
    /// `invoke_model_gateway(purpose = ProviderProbe)`, so the startup-storm gate, provider health
    /// accounting, usage ledger and sample capture all happen once at one exit. `Err` is reserved
    /// for probe *configuration* problems (missing credentials, unresolvable target); a provider
    /// that fails inference is reported as `ok: false` in `json` with the gateway-recorded health.
    pub(crate) async fn run_provider_probe(
        self: &Arc<Self>,
        req: &ProviderProbeReq,
    ) -> Result<ProviderProbeOutcome, crate::KernelError> {
        let started = std::time::Instant::now();
        let endpoint = self.resolve_provider_probe_endpoint(req).await?;
        let model = endpoint.model.clone();
        let kind = req.kind.trim().to_ascii_lowercase();
        let account_id = endpoint
            .extra_headers
            .get("chatgpt-account-id")
            .map(String::as_str);
        let key_id = ha_operators::stats_op::redact_key_identifier(
            &kind,
            endpoint.api_key.as_deref(),
            account_id,
        );
        let provider_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|id| canonical_provider_id(id).to_string());
        let probe_req = Self::provider_probe_model_request(endpoint);

        let call = ModelGatewayCall {
            purpose: ModelCallPurpose::ProviderProbe,
            task_id: None,
            agent_key: None,
            project_id: None,
            cache_key: None,
            session_id: None,
            resolved_provider_id: provider_id.as_deref(),
            resolved_key_id: Some(&key_id),
            max_retries: 1,
        };

        let result = self.invoke_model_gateway(&call, &probe_req).await;
        let latency_ms = started.elapsed().as_millis() as u64;
        // The gateway already recorded the outcome; read it back instead of recording again.
        let health = provider_id
            .as_deref()
            .and_then(|pid| self.get_provider_health_state(pid));
        let health_json = serde_json::to_value(&health).unwrap_or(Value::Null);
        let json = match result {
            Ok(outcome) => json!({
                "ok": true,
                "model": outcome.model,
                "latencyMs": latency_ms,
                "replyPreview": outcome.text.trim().chars().take(80).collect::<String>(),
                "providerHealth": health_json,
            }),
            Err(e) => json!({
                "ok": false,
                "model": model,
                "latencyMs": latency_ms,
                "error": format!("[{}] {}", e.code, e.message),
                "providerHealth": health_json,
            }),
        };
        Ok(ProviderProbeOutcome { json, health })
    }

    /// Read-only view of the health entry the model gateway recorded for `provider_id`.
    fn get_provider_health_state(&self, provider_id: &str) -> Option<ProviderHealthState> {
        let canon = canonical_provider_id(provider_id);
        self.read_state().provider_health.get(canon).cloned()
    }

    /// Executes a real minimal 1-message prompt probe (`"Reply with OK only."`) against a provider
    /// in `provider_pool` and returns the state the unified model gateway recorded for it.
    ///
    /// A startup-storm gate rejection surfaces as an `Err` and records nothing, so a gated probe is
    /// never mistaken for a provider fault.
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

        let outcome = self
            .run_provider_probe(&probe_req)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(h) = outcome.health {
            return Ok(h);
        }
        // Fail closed: the gateway refused the probe before any provider was contacted (for example
        // a paused startup-storm gate). Keep the last recorded state and surface the reason.
        let reason = outcome
            .json
            .get("error")
            .and_then(|x| x.as_str())
            .unwrap_or("provider probe failed");
        Err(format!("{reason}（探活被拒绝，未发起推理）"))
    }

    /// Probes all enabled providers in parallel (bounded) using real minimal prompts.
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
                "lastModel": h.last_model,
                "lastError": h.last_error,
                "cooldownUntilMs": h.cooldown_until_ms,
                "totalProbes": h.total_probes,
                "totalFailures": h.total_failures,
                "failoverCount": h.failover_count,
            }));
        }

        let mut role_chains: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for role in ["ceo", "explicit", "implicit", "planner", "worker", "reviewer", "memory"] {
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
        }

        json!({
            "ok": true,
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
            loop {
                // A paused startup-storm gate blocks inference; probing through the unified gateway
                // would only be rejected, so skip the round instead of manufacturing failures.
                if !rt.get_startup_inference_gate().paused {
                    let _ = rt.probe_all_providers_health().await;
                }
                let base_secs = rt.config.provider_probe_interval_secs.max(30);
                let interval_secs = if rt.power_mode_config().enabled {
                    base_secs.saturating_mul(2)
                } else {
                    base_secs
                };
                tokio::time::sleep(Duration::from_secs(interval_secs)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KernelRuntime;
    use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
    use std::sync::Arc;

    /// A provider that is unreachable by construction: the probe must never reach it while the
    /// startup-storm gate is paused.
    fn unreachable_provider_pool() -> BTreeMap<String, ProviderPoolEntry> {
        let mut pool = BTreeMap::new();
        pool.insert(
            "probe-gate".into(),
            ProviderPoolEntry {
                id: "probe-gate".into(),
                kind: "http".into(),
                label: Some("Probe Gate".into()),
                enabled: true,
                protocol: Some("responses".into()),
                // Reserved TEST-NET address: any real HTTP attempt would hang until timeout.
                base_url: Some("http://192.0.2.1:9".into()),
                api_key: Some("sk-probe-gate-test-key".into()),
                profile: None,
                model: Some("probe-test-model".into()),
                models: vec!["probe-test-model".into()],
                headers: BTreeMap::new(),
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: Some(30_000),
            },
        );
        pool
    }

    fn probe_gate_runtime(tag: &str) -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "ha-probe-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            // Real (non-fake) provider mode: the fake guard must not be what blocks the probe.
            provider: Some("rcc".into()),
            ..Default::default()
        }));
        cfg.provider_pool = unreachable_provider_pool();
        cfg.default_provider_id = Some("probe-gate".into());
        cfg.default_endpoint.base_url = "http://192.0.2.1:9".into();
        cfg.default_endpoint.model = "probe-test-model".into();
        let rt = KernelRuntime::new(cfg, false);
        (rt, dir)
    }

    #[tokio::test]
    async fn probe_is_blocked_by_startup_gate() {
        let (rt, dir) = probe_gate_runtime("gate");
        {
            let mut st = rt.write_state();
            st.startup_inference_gate.paused = true;
        }

        let started = std::time::Instant::now();
        let res = Arc::clone(&rt).probe_provider_health_now("probe-gate").await;
        let elapsed = started.elapsed();

        let err = res.expect_err("paused startup gate must fail the probe, not bypass it");
        assert!(
            err.contains("startup_gate_paused"),
            "probe must be rejected by the startup gate, got: {err}"
        );
        // No real HTTP happened: an actual connection attempt to 192.0.2.1:9 would consume the
        // 30s configured timeout (or at least far longer than the gate rejection path).
        assert!(
            elapsed < Duration::from_secs(5),
            "probe must not attempt real HTTP while gated; took {elapsed:?}"
        );
        // Nothing was recorded: the gate blocked before the provider was ever contacted.
        let health = rt.read_state().provider_health.get("probe-gate").cloned();
        assert!(
            health.map(|h| h.last_success_at_ms.is_none() && h.total_probes == 0)
                .unwrap_or(true),
            "gated probe must not record any provider outcome"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn probe_does_not_double_record_health() {
        let (rt, dir) = probe_gate_runtime("double");
        // Deterministic connection refusal without network egress.
        {
            let mut st = rt.write_state();
            st.provider_pool
                .get_mut("probe-gate")
                .expect("probe provider present")
                .base_url = Some("http://127.0.0.1:1".into());
        }

        let _ = Arc::clone(&rt).probe_provider_health_now("probe-gate").await;

        let health = rt
            .read_state()
            .provider_health
            .get("probe-gate")
            .cloned()
            .expect("failed probe must be recorded exactly once");
        assert_eq!(
            health.consecutive_failures, 1,
            "probe must be accounted once (double accounting would yield 2)"
        );
        assert_eq!(
            health.total_probes, 1,
            "probe must be accounted once (double accounting would yield 2)"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
