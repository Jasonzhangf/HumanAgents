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
                    let _ignored = notified.as_mut().enable();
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
                            let _ignored = notified.as_mut().enable();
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
        default_fallback_provider: Option<&str>,
        subagent_defaults: &BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<Vec<String>, crate::KernelError> {
        crate::provider_router::validate_provider_routing_via_chip(
            self,
            default_provider,
            default_fallback_provider,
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

        let effective_global_fallbacks: Vec<String> =
            if let Some(ref p) = st.default_fallback_provider_id {
                let entry = match st.default_fallback_model_id.as_deref() {
                    Some(m) if !m.trim().is_empty() => format!("{p}/{}", m.trim()),
                    _ => p.clone(),
                };
                vec![entry]
            } else {
                self.config.global_fallback_providers.clone()
            };
        let mut role_chains: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut role_tiers: BTreeMap<String, ProviderPoolHealthTier> = BTreeMap::new();
        for role in ["ceo", "explicit", "implicit", "worker", "reviewer", "auditor", "memory"] {
            let chain = resolve_ordered_fallback_chain(
                role,
                &[],
                &st.subagent_defaults,
                &st.provider_pool,
                &effective_global_fallbacks,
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
                    &effective_global_fallbacks,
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
        crate::provider_router::resolve_next_healthy_task_fallback_via_chip(
            self,
            snap,
            exclude_providers,
        )
        .await
    }
}

