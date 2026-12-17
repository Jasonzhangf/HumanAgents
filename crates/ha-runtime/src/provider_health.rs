use crate::cluster::now_epoch_ms;
use crate::codex_oauth::ProviderProbeReq;
use crate::KernelRuntime;
use ha_config::canonical_provider_id;
use ha_operators::fsm::ErrorKind;
use ha_operators::provider_health_op::{
    effective_circuit_state, evaluate_pool_health_tier, evaluate_role_health_tier,
    is_provider_routable, record_probe_failure, record_probe_success,
    resolve_ordered_fallback_chain, rolling_10m_latency_stats, try_is_provider_routable,
    ProviderHealthState, ProviderPoolHealthTier,
};
use ha_operators::subjects::s10_provider_routing::{
    evaluate_provider_congestion_gate, s10_provider_congestion_feedback,
    AdmittedProviderCongestionGate, ProviderCongestionFeedbackRequest,
    ProviderCongestionGateRequest, DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;
use ha_types::{ModelEndpointConfig, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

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

pub(crate) fn task_jitter_seed(task_id: &str) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let hash = task_id
        .bytes()
        .fold(0u64, |acc, b| acc.wrapping_mul(131).wrapping_add(b as u64));
    nanos ^ hash
}

pub(crate) struct ProviderInflightGuard<'a> {
    rt: &'a KernelRuntime,
    provider_id: String,
}

impl Drop for ProviderInflightGuard<'_> {
    fn drop(&mut self) {
        {
            let mut st = self.rt.write_state();
            let cur = st
                .provider_inflight
                .entry(self.provider_id.clone())
                .or_insert(0);
            *cur = cur.saturating_sub(1);
        }
        self.rt.provider_gate_notify.notify_waiters();
    }
}

struct ProviderWaitTicketGuard<'a> {
    rt: &'a KernelRuntime,
    provider_id: String,
    ticket: u64,
    active: bool,
}

impl Drop for ProviderWaitTicketGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        {
            let mut st = self.rt.write_state();
            if let Some(q) = st.provider_wait_queues.get_mut(&self.provider_id) {
                q.retain(|&t| t != self.ticket);
                if q.is_empty() {
                    st.provider_wait_queues.remove(&self.provider_id);
                }
            }
        }
        self.rt.provider_gate_notify.notify_waiters();
    }
}

impl KernelRuntime {
    fn congestion_clock_ms(&self) -> u64 {
        if tokio::runtime::Handle::try_current().is_ok() {
            let origin = self
                .congestion_clock_origin
                .get_or_init(tokio::time::Instant::now);
            tokio::time::Instant::now()
                .saturating_duration_since(*origin)
                .as_millis() as u64
                + 1
        } else {
            now_epoch_ms()
        }
    }

    pub(crate) fn record_provider_congestion_retry_feedback(
        &self,
        provider_id: &str,
        error_kind: ErrorKind,
        attempt: usize,
        base_delay_ms: u64,
        task_id: &str,
    ) -> u64 {
        let canon = canonical_provider_id(provider_id).to_string();
        let now_ms = self.congestion_clock_ms();
        let seed = task_jitter_seed(task_id);
        let feedback_chip = s10_provider_congestion_feedback();
        let (effective_delay_ms, notify_waiters) = {
            let mut st = self.write_state();
            let prev = st.provider_congestion.get(&canon).copied().unwrap_or_default();
            match feedback_chip.run(
                &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                ProviderCongestionFeedbackRequest {
                    prev_state: prev,
                    is_success: false,
                    error_kind,
                    attempt,
                    base_delay_ms,
                    now_ms,
                    jitter_seed: seed,
                },
            ) {
                Ok(out) => {
                    st.provider_congestion.insert(canon, out.next_state);
                    (out.effective_retry_delay_ms, out.notify_waiters)
                }
                Err(_) => (base_delay_ms, false),
            }
        };
        if notify_waiters {
            self.provider_gate_notify.notify_waiters();
        }
        effective_delay_ms
    }

    pub(crate) fn record_provider_congestion_success(&self, provider_id: &str) {
        let canon = canonical_provider_id(provider_id).to_string();
        let now_ms = self.congestion_clock_ms();
        let feedback_chip = s10_provider_congestion_feedback();
        let notify = {
            let mut st = self.write_state();
            let prev = st.provider_congestion.get(&canon).copied().unwrap_or_default();
            if prev.level == 0 && prev.cooldown_until_ms == 0 && prev.max_inflight_cap == 0 {
                false
            } else {
                match feedback_chip.run(
                    &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                    ProviderCongestionFeedbackRequest {
                        prev_state: prev,
                        is_success: true,
                        error_kind: ErrorKind::Unknown,
                        attempt: 0,
                        base_delay_ms: 0,
                        now_ms,
                        jitter_seed: 0,
                    },
                ) {
                    Ok(out) => {
                        st.provider_congestion.insert(canon, out.next_state);
                        out.notify_waiters
                    }
                    Err(_) => false,
                }
            }
        };
        if notify {
            self.provider_gate_notify.notify_waiters();
        }
    }

    pub(crate) async fn acquire_provider_congestion_permit(
        &self,
        provider_id: &str,
        task_id: &str,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Option<ProviderInflightGuard<'_>> {
        if *abort_rx.borrow() {
            return None;
        }
        let canon = canonical_provider_id(provider_id).to_string();
        let stagger_ms = 250 + (task_id
            .bytes()
            .fold(0u64, |acc, b| acc.wrapping_mul(131).wrapping_add(b as u64))
            % 1_250);
        let ticket = {
            let mut st = self.write_state();
            st.next_provider_wait_ticket = st.next_provider_wait_ticket.wrapping_add(1).max(1);
            let ticket = st.next_provider_wait_ticket;
            st.provider_wait_queues
                .entry(canon.clone())
                .or_default()
                .push_back(ticket);
            ticket
        };
        let mut wait_guard = ProviderWaitTicketGuard {
            rt: self,
            provider_id: canon.clone(),
            ticket,
            active: true,
        };
        let mut noted_wait_state: u8 = 0;
        loop {
            if *abort_rx.borrow() {
                return None;
            }
            let notified = self.provider_gate_notify.notified();
            tokio::pin!(notified);
            let (decision, notify_more_waiters) = {
                let now_ms = self.congestion_clock_ms();
                let mut st = self.write_state();
                let is_head = st
                    .provider_wait_queues
                    .get(&canon)
                    .and_then(|q| q.front())
                    .copied()
                    == Some(ticket);
                if !is_head {
                    let _ = notified.as_mut().enable();
                    (AdmittedProviderCongestionGate::WaitInflightSlot, false)
                } else {
                    let congestion = st.provider_congestion.get(&canon).copied().unwrap_or_default();
                    let inflight = st.provider_inflight.get(&canon).copied().unwrap_or(0);
                    let res = evaluate_provider_congestion_gate(ProviderCongestionGateRequest {
                        congestion,
                        inflight,
                        now_ms,
                        stagger_ms,
                    })
                    .unwrap_or(AdmittedProviderCongestionGate::Admit);
                    match res {
                        AdmittedProviderCongestionGate::Admit => {
                            if let Some(q) = st.provider_wait_queues.get_mut(&canon) {
                                q.pop_front();
                                if q.is_empty() {
                                    st.provider_wait_queues.remove(&canon);
                                }
                            }
                            let new_inflight = {
                                let slot = st.provider_inflight.entry(canon.clone()).or_insert(0);
                                *slot += 1;
                                *slot
                            };
                            let cap = congestion.max_inflight_cap;
                            let has_more_waiters = st
                                .provider_wait_queues
                                .get(&canon)
                                .is_some_and(|q| !q.is_empty());
                            let notify_more =
                                has_more_waiters && (cap == 0 || new_inflight < cap);
                            (AdmittedProviderCongestionGate::Admit, notify_more)
                        }
                        AdmittedProviderCongestionGate::WaitInflightSlot => {
                            let _ = notified.as_mut().enable();
                            (AdmittedProviderCongestionGate::WaitInflightSlot, false)
                        }
                        AdmittedProviderCongestionGate::WaitCooldown { wait_ms } => {
                            (AdmittedProviderCongestionGate::WaitCooldown { wait_ms }, false)
                        }
                    }
                }
            };
            match decision {
                AdmittedProviderCongestionGate::Admit => {
                    wait_guard.active = false;
                    if notify_more_waiters {
                        self.provider_gate_notify.notify_waiters();
                    }
                    return Some(ProviderInflightGuard {
                        rt: self,
                        provider_id: canon,
                    });
                }
                AdmittedProviderCongestionGate::WaitCooldown { wait_ms } => {
                    if noted_wait_state != 1 {
                        noted_wait_state = 1;
                        self.note_task_live_step_label(
                            task_id,
                            &format!("等待模型退避冷却（{canon}）"),
                        );
                    }
                    tokio::select! {
                        biased;
                        _ = abort_rx.wait_for(|a| *a) => return None,
                        _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                    }
                }
                AdmittedProviderCongestionGate::WaitInflightSlot => {
                    if noted_wait_state != 2 {
                        noted_wait_state = 2;
                        self.note_task_live_step_label(
                            task_id,
                            &format!("排队等待模型槽位（{canon}）"),
                        );
                    }
                    tokio::select! {
                        biased;
                        _ = abort_rx.wait_for(|a| *a) => return None,
                        _ = &mut notified => {}
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    }
                }
            }
        }
    }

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

    /// Validates routing config (`defaultProvider` / `subagentDefaults`) via `S10_PROVIDER_SELECT`
    /// and returns non-blocking cached health warnings learned from real traffic.
    /// Probes are strictly manual-only (triggered only by explicit user UI clicks), never on save.
    pub async fn validate_provider_routing_with_probe(
        self: &Arc<Self>,
        default_provider: Option<&str>,
        subagent_defaults: &BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<Vec<String>, crate::KernelError> {
        crate::subjects::s10_provider_routing::validate_provider_routing_via_chip(
            self,
            default_provider,
            subagent_defaults,
        )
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
        for role in ["ceo", "explicit", "implicit", "worker", "reviewer", "auditor", "memory"] {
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

    /// Resolves the next healthy fallback endpoint from the ordered multi-level backup chain
    /// via `S10_PROVIDER_FAILOVER`, skipping every provider already in `exclude_providers`.
    pub async fn resolve_next_healthy_fallback_endpoint(
        &self,
        snap: &TaskSnapshot,
        exclude_providers: &[String],
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        crate::subjects::s10_provider_routing::resolve_next_healthy_task_fallback_via_chip(
            self,
            snap,
            exclude_providers,
        )
        .await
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
            crate::subjects::s10_provider_routing::admit_provider_select(&rt, ha_types::ProviderSelectMode::DefaultPoolOnly, None, None, None, None, false, false, true).ok().and_then(|a| rt.read_state().provider_pool.get(&a.selected_provider_id).cloned())
                .map(|e| e.id),
            Some("rcc-responses".to_string())
        );

        // Single transient RCC timeout leaves rcc-responses Degraded (still routable, NOT hard-banned)
        rt.record_provider_outcome("rcc-responses", false, 30_000, Some("gpt-5.4"), Some("timeout"));
        assert_eq!(
            crate::subjects::s10_provider_routing::admit_provider_select(&rt, ha_types::ProviderSelectMode::DefaultPoolOnly, None, None, None, None, false, false, true).ok().and_then(|a| rt.read_state().provider_pool.get(&a.selected_provider_id).cloned())
                .map(|e| e.id),
            Some("rcc-responses".to_string())
        );

        // After 3 consecutive failures, circuit opens -> table falls through to alt-http
        rt.record_provider_outcome("rcc-responses", false, 30_000, Some("gpt-5.4"), Some("timeout"));
        rt.record_provider_outcome("rcc-responses", false, 30_000, Some("gpt-5.4"), Some("timeout"));
        assert_eq!(
            crate::subjects::s10_provider_routing::admit_provider_select(&rt, ha_types::ProviderSelectMode::DefaultPoolOnly, None, None, None, None, false, false, true).ok().and_then(|a| rt.read_state().provider_pool.get(&a.selected_provider_id).cloned())
                .map(|e| e.id),
            Some("alt-http".to_string())
        );

        // Explicit configured default takes priority 1 when routable
        {
            let mut st = rt.write_state();
            st.default_provider_id = Some("agy-local".into());
        }
        assert_eq!(
            crate::subjects::s10_provider_routing::admit_provider_select(&rt, ha_types::ProviderSelectMode::DefaultPoolOnly, None, None, None, None, false, false, true).ok().and_then(|a| rt.read_state().provider_pool.get(&a.selected_provider_id).cloned())
                .map(|e| e.id),
            Some("agy-local".to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn s10_healthy_fallback_skips_open_circuit_and_isolates_design_members() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-s10-health-fb-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("http".into()),
            ..Default::default()
        }));
        cfg.provider_mode = "rcc".into();
        let rt = KernelRuntime::new(cfg, false);

        let mk_entry = |id: &str| ha_config::ProviderPoolEntry {
            id: id.into(),
            kind: "http".into(),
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
            st.provider_pool.clear();
            st.provider_pool.insert("p1".into(), mk_entry("p1"));
            st.provider_pool.insert("p2".into(), mk_entry("p2"));
            st.provider_pool.insert("p3".into(), mk_entry("p3"));
            st.subagent_defaults.insert(
                "worker".into(),
                ha_config::SubagentDefaultConfig {
                    provider: Some("p1".into()),
                    fallback_providers: vec!["p2/m2".into(), "p3/m3".into()],
                    ..Default::default()
                },
            );
        }

        // Trip circuit on p2 so p3 is selected first and p2 is skipped when non-routable.
        for _ in 0..3 {
            rt.record_provider_outcome("p2", false, 500, Some("m2"), Some("503"));
        }
        assert!(!crate::subjects::s10_provider_routing::admit_provider_select(&rt, ha_types::ProviderSelectMode::RoutingValidation, None, None, Some("p2"), None, false, true, false).map(|a| a.auth_and_probe_routable).unwrap_or(false));
        assert!(crate::subjects::s10_provider_routing::admit_provider_select(&rt, ha_types::ProviderSelectMode::RoutingValidation, None, None, Some("p3"), None, false, true, false).map(|a| a.auth_and_probe_routable).unwrap_or(false));

        let mut worker_snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-health-fb",
            "title": "health fb",
            "directive": "run",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
            "subagentRole": "worker"
        }))
        .unwrap();

        let (ep, pid, _) = rt
            .resolve_next_healthy_fallback_endpoint(&worker_snap, &["p1".into()])
            .await
            .expect("healthy fallback")
            .expect("p3 selected");
        assert_eq!(pid, "p3");
        assert_eq!(ep.model, "m3");

        // Design members never receive cross-provider failover.
        worker_snap.agent_key = Some("design:sess-1:m1".into());
        assert!(rt
            .resolve_next_healthy_fallback_endpoint(&worker_snap, &[])
            .await
            .unwrap()
            .is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_provider_congestion_gate_throttles_waits_for_slot_cancels_and_recovers() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-congestion-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1. RateLimited escalates level and reduces AIMD cap (1->2, 2->1) via S10 feedback chip
        let d1 = rt.record_provider_congestion_retry_feedback(
            "p-cong",
            ErrorKind::RateLimited,
            1,
            2_000,
            "task-1",
        );
        assert!(d1 >= 4_000, "expected >=4000ms staggered retry delay on level 1, got {d1}");
        let d2 = rt.record_provider_congestion_retry_feedback(
            "p-cong",
            ErrorKind::RateLimited,
            2,
            2_000,
            "task-2",
        );
        assert!(d2 >= 8_000, "expected >=8000ms staggered retry delay on level 2, got {d2}");
        {
            let st = rt.read_state();
            let c = st.provider_congestion.get("p-cong").unwrap();
            assert_eq!(c.level, 2);
            assert_eq!(c.max_inflight_cap, 1);
        }

        // 2. Cancellation during active cooldown exits immediately without leaking permits
        let (abort_tx, mut abort_rx_cancel) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = abort_tx.send(true);
        });
        assert!(rt
            .acquire_provider_congestion_permit("p-cong", "task-cancel", &mut abort_rx_cancel)
            .await
            .is_none());
        assert_eq!(rt.read_state().provider_inflight.get("p-cong").copied().unwrap_or(0), 0);

        // 3. Expire cooldown while keeping AIMD max_inflight_cap == 1 -> second acquirer waits until drop
        {
            let mut st = rt.write_state();
            st.provider_congestion.get_mut("p-cong").unwrap().cooldown_until_ms = 0;
        }
        let (_tx1, mut rx1) = tokio::sync::watch::channel(false);
        let permit1 = rt
            .acquire_provider_congestion_permit("p-cong", "task-1", &mut rx1)
            .await
            .expect("first slot must be admitted");
        assert_eq!(rt.read_state().provider_inflight.get("p-cong").copied(), Some(1));

        let rt_clone = Arc::clone(&rt);
        let waiter = tokio::spawn(async move {
            let (_tx2, mut rx2) = tokio::sync::watch::channel(false);
            let p2 = rt_clone
                .acquire_provider_congestion_permit("p-cong", "task-2", &mut rx2)
                .await
                .expect("second slot admitted once first drops");
            drop(p2);
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!waiter.is_finished(), "cap=1 must hold second concurrent caller until first drops");
        drop(permit1);
        waiter.await.unwrap();
        assert_eq!(rt.read_state().provider_inflight.get("p-cong").copied(), Some(0));

        // 4. Smooth multi-success AIMD recovery: 4 successes hold cap=6 (level 1), 8 more clear to cap=0
        for _ in 0..4 {
            rt.record_provider_congestion_success("p-cong");
        }
        {
            let st = rt.read_state();
            let c = st.provider_congestion.get("p-cong").unwrap();
            assert_eq!(c.level, 1);
            assert_eq!(c.max_inflight_cap, 6);
        }
        for _ in 0..7 {
            rt.record_provider_congestion_success("p-cong");
        }
        {
            let st = rt.read_state();
            let c = st.provider_congestion.get("p-cong").unwrap();
            assert_eq!(c.level, 1);
            assert_eq!(c.recovery_success_streak, 7);
            assert_eq!(c.max_inflight_cap, 6);
        }
        rt.record_provider_congestion_success("p-cong");
        {
            let st = rt.read_state();
            let c = st.provider_congestion.get("p-cong").unwrap();
            assert_eq!(c.level, 0);
            assert_eq!(c.max_inflight_cap, 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn fifo_wait_queue_preserves_order_and_cancellation_unblocks_next_waiter() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-fifo-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // Set cap=1 with no cooldown so queued waiters serialize strictly in FIFO order.
        {
            let mut st = rt.write_state();
            st.provider_congestion.insert(
                "p-fifo".into(),
                ha_operators::retry_op::ProviderCongestionState {
                    level: 2,
                    recovery_success_streak: 0,
                    cooldown_until_ms: 0,
                    max_inflight_cap: 1,
                },
            );
        }

        let (_tx0, mut rx0) = tokio::sync::watch::channel(false);
        let holder = rt
            .acquire_provider_congestion_permit("p-fifo", "task-0", &mut rx0)
            .await
            .expect("initial slot admitted");

        let (order_tx, mut order_rx) = tokio::sync::mpsc::unbounded_channel();
        let (abort1_tx, mut rx1) = tokio::sync::watch::channel(false);
        let (_tx2, mut rx2) = tokio::sync::watch::channel(false);

        let rt1 = Arc::clone(&rt);
        let w1 = tokio::spawn(async move {
            let p = rt1
                .acquire_provider_congestion_permit("p-fifo", "task-1", &mut rx1)
                .await;
            drop(p);
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        let rt2 = Arc::clone(&rt);
        let tx2_order = order_tx.clone();
        let w2 = tokio::spawn(async move {
            let p = rt2
                .acquire_provider_congestion_permit("p-fifo", "task-2", &mut rx2)
                .await
                .expect("waiter 2 admitted after waiter 1 cancels and holder drops");
            let _ = tx2_order.send("task-2");
            drop(p);
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        let rt3 = Arc::clone(&rt);
        let tx3_order = order_tx.clone();
        let w3 = tokio::spawn(async move {
            let (_tx3, mut rx3) = tokio::sync::watch::channel(false);
            let p = rt3
                .acquire_provider_congestion_permit("p-fifo", "task-3", &mut rx3)
                .await
                .expect("waiter 3 admitted after waiter 2");
            let _ = tx3_order.send("task-3");
            drop(p);
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Cancel head waiter 1 while still queued; dropping holder must admit waiter 2 before waiter 3.
        let _ = abort1_tx.send(true);
        w1.await.unwrap();
        assert!(!w2.is_finished() && !w3.is_finished());

        drop(holder);
        w2.await.unwrap();
        w3.await.unwrap();

        assert_eq!(order_rx.recv().await, Some("task-2"));
        assert_eq!(order_rx.recv().await, Some("task-3"));
        assert_eq!(rt.read_state().provider_inflight.get("p-fifo").copied(), Some(0));
        assert!(rt.read_state().provider_wait_queues.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
