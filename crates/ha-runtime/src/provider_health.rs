use crate::cluster::now_epoch_ms;
use crate::codex_oauth::ProviderProbeReq;
use crate::KernelRuntime;
use ha_config::canonical_provider_id;
use ha_operators::fsm::ErrorKind;
use ha_operators::provider_health_op::{
    effective_circuit_state, evaluate_pool_health_tier, evaluate_role_health_tier,
    record_probe_failure, record_probe_success,
    resolve_ordered_fallback_chain, rolling_10m_latency_stats, try_is_provider_routable,
    ProviderHealthState, ProviderPoolHealthTier,
};
use ha_operators::cache_slot_op::{
    build_prefix_warmup_key, evaluate_prefix_warmup_gate, is_local_deployed_provider,
    resolve_effective_provider_max_inflight, PrefixWarmupDisposition, PrefixWarmupGateInput,
    PREFIX_WARMUP_LEADER_MAX_WAIT_MS, PREFIX_WARMUP_TTL_MS,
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

fn is_non_chat_probe_model(model: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "tts-",
        "whisper-",
        "dall-e-",
        "gpt-image-",
        "text-embedding-",
        "embedding-",
        "omni-moderation-",
        "text-moderation-",
        "sora-",
        "babbage-",
        "davinci-",
    ];
    const CONTAINS: &[&str] = &["-realtime-", "-audio-", "-transcribe"];
    let low = model.trim().to_ascii_lowercase();
    ha_types::text_match::starts_with_any(&low, PREFIXES)
        || ha_types::text_match::contains_any_ascii_ci(&low, CONTAINS)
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
            let mut st = self.rt.write_provider();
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
            let mut st = self.rt.write_provider();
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

pub(crate) struct PrefixWarmupGuard<'a> {
    rt: &'a KernelRuntime,
    warmup_key: String,
    task_id: String,
    is_leader: bool,
    released: bool,
}

impl<'a> PrefixWarmupGuard<'a> {
    /// Marks the shared prefix key as freshly warmed and immediately wakes waiting siblings.
    pub(crate) fn mark_warmed(&mut self) {
        let now_ms = self.rt.congestion_clock_ms();
        let should_notify = {
            let mut st = self.rt.write_provider();
            st.prefix_warmup_last_warmed_ms
                .insert(self.warmup_key.clone(), now_ms);
            let cleared = if self.is_leader
                && st
                    .prefix_warmup_active_leader
                    .get(&self.warmup_key)
                    .map(String::as_str)
                    == Some(self.task_id.as_str())
            {
                st.prefix_warmup_active_leader.remove(&self.warmup_key);
                true
            } else {
                false
            };
            self.released = true;
            cleared || self.is_leader
        };
        if should_notify {
            self.rt.prefix_warmup_notify.notify_waiters();
        }
    }
}

impl Drop for PrefixWarmupGuard<'_> {
    fn drop(&mut self) {
        if !self.is_leader || self.released {
            return;
        }
        let cleared = {
            let mut st = self.rt.write_provider();
            if st
                .prefix_warmup_active_leader
                .get(&self.warmup_key)
                .map(String::as_str)
                == Some(self.task_id.as_str())
            {
                st.prefix_warmup_active_leader.remove(&self.warmup_key);
                true
            } else {
                false
            }
        };
        if cleared {
            self.rt.prefix_warmup_notify.notify_waiters();
        }
    }
}


pub(crate) struct PrefixWarmupGateRequest<'a> {
    pub provider_id: &'a str,
    pub model: &'a str,
    pub project_scope: &'a str,
    pub role_tag: &'a str,
    pub task_id: &'a str,
    pub is_first_step: bool,
    pub is_concurrent_subagent: bool,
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
            let mut st = self.write_provider();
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
            let mut st = self.write_provider();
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

    pub(crate) async fn acquire_prefix_warmup_gate(
        &self,
        request: PrefixWarmupGateRequest<'_>,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Option<PrefixWarmupGuard<'_>> {
        let PrefixWarmupGateRequest {
            provider_id,
            model,
            project_scope,
            role_tag,
            task_id,
            is_first_step,
            is_concurrent_subagent,
        } = request;
        if *abort_rx.borrow() {
            return None;
        }
        let canon = canonical_provider_id(provider_id);
        let warmup_key = build_prefix_warmup_key(canon, model, project_scope, role_tag);
        let wait_started = tokio::time::Instant::now();
        let mut noted_wait = false;
        loop {
            if *abort_rx.borrow() {
                return None;
            }
            let notified = self.prefix_warmup_notify.notified();
            tokio::pin!(notified);
            let disposition = {
                let now_ms = self.congestion_clock_ms();
                let mut st = self.write_provider();
                let has_fresh_warm_prefix = st
                    .prefix_warmup_last_warmed_ms
                    .get(&warmup_key)
                    .is_some_and(|&warmed_ms| {
                        now_ms.saturating_sub(warmed_ms) <= PREFIX_WARMUP_TTL_MS
                    });
                let active_leader = st.prefix_warmup_active_leader.get(&warmup_key);
                let has_active_leader =
                    active_leader.is_some_and(|leader| leader.as_str() != task_id);
                let d = evaluate_prefix_warmup_gate(PrefixWarmupGateInput {
                    is_first_step,
                    is_concurrent_subagent,
                    has_fresh_warm_prefix,
                    has_active_leader,
                });
                match d {
                    PrefixWarmupDisposition::LeadWarmup => {
                        st.prefix_warmup_active_leader
                            .insert(warmup_key.clone(), task_id.to_string());
                    }
                    PrefixWarmupDisposition::WaitWarmupLeader => {
                        let _ignored = notified.as_mut().enable();
                    }
                    PrefixWarmupDisposition::ProceedWarm => {}
                }
                d
            };
            match disposition {
                PrefixWarmupDisposition::ProceedWarm => {
                    return Some(PrefixWarmupGuard {
                        rt: self,
                        warmup_key,
                        task_id: task_id.to_string(),
                        is_leader: false,
                        released: true,
                    });
                }
                PrefixWarmupDisposition::LeadWarmup => {
                    return Some(PrefixWarmupGuard {
                        rt: self,
                        warmup_key,
                        task_id: task_id.to_string(),
                        is_leader: true,
                        released: false,
                    });
                }
                PrefixWarmupDisposition::WaitWarmupLeader => {
                    let elapsed_ms = wait_started.elapsed().as_millis() as u64;
                    if elapsed_ms >= PREFIX_WARMUP_LEADER_MAX_WAIT_MS {
                        return Some(PrefixWarmupGuard {
                            rt: self,
                            warmup_key,
                            task_id: task_id.to_string(),
                            is_leader: false,
                            released: true,
                        });
                    }
                    if !noted_wait {
                        noted_wait = true;
                        self.note_task_live_step_label(
                            task_id,
                            &format!("等待同角色首步前缀预热（{role_tag}）"),
                        );
                    }
                    let remaining_ms = PREFIX_WARMUP_LEADER_MAX_WAIT_MS
                        .saturating_sub(elapsed_ms)
                        .min(5_000);
                    tokio::select! {
                        biased;
                        _ = abort_rx.wait_for(|a| *a) => return None,
                        _ = &mut notified => {}
                        _ = tokio::time::sleep(Duration::from_millis(remaining_ms)) => {}
                    }
                }
            }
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
            let mut st = self.write_provider();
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
                let mut st = self.write_provider();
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
                    let configured_cap = st
                        .provider_max_inflight
                        .get(&canon)
                        .or_else(|| st.provider_max_inflight.get(provider_id.trim()))
                        .copied();
                    let is_local = if let Some(entry) = st
                        .provider_pool
                        .get(&canon)
                        .or_else(|| st.provider_pool.get(provider_id.trim()))
                    {
                        is_local_deployed_provider(
                            &canon,
                            entry.base_url.as_deref().unwrap_or(""),
                            entry.label.as_deref().unwrap_or(""),
                            entry.model.as_deref().unwrap_or(""),
                            &entry.models,
                        )
                    } else if let Some(ep) = self
                        .config
                        .providers
                        .get(&canon)
                        .or_else(|| self.config.providers.get(provider_id.trim()))
                    {
                        is_local_deployed_provider(&canon, &ep.base_url, "", &ep.model, &[])
                    } else if self
                        .config
                        .safe_backup_provider
                        .provider_id
                        .as_deref()
                        .map(canonical_provider_id)
                        == Some(canon.as_str())
                    {
                        is_local_deployed_provider(
                            &canon,
                            self.config.safe_backup_provider.base_url.as_deref().unwrap_or(""),
                            self.config.safe_backup_provider.label.as_deref().unwrap_or(""),
                            self.config.safe_backup_provider.model.as_deref().unwrap_or(""),
                            &[],
                        )
                    } else {
                        is_local_deployed_provider(&canon, "", "", "", &[])
                    };
                    let effective_cap = resolve_effective_provider_max_inflight(
                        configured_cap,
                        is_local,
                        congestion.max_inflight_cap,
                    );
                    let inflight = st.provider_inflight.get(&canon).copied().unwrap_or(0);
                    let res = evaluate_provider_congestion_gate(ProviderCongestionGateRequest {
                        congestion: ha_operators::retry_op::ProviderCongestionState {
                            max_inflight_cap: effective_cap,
                            ..congestion
                        },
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
                            let has_more_waiters = st
                                .provider_wait_queues
                                .get(&canon)
                                .is_some_and(|q| !q.is_empty());
                            let notify_more = has_more_waiters
                                && (effective_cap == 0 || new_inflight < effective_cap);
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
        let (updated, recovered_from_impaired) = {
            let mut st = self.write_provider();
            let entry = st
                .provider_health
                .entry(canon.clone())
                .or_insert_with(|| ProviderHealthState::new(&canon));
            let prev_eff = effective_circuit_state(entry, now)
                .ok()
                .unwrap_or(entry.circuit);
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
            let recovered = ok
                && matches!(
                    prev_eff,
                    ha_operators::provider_health_op::CircuitState::Open
                        | ha_operators::provider_health_op::CircuitState::HalfOpen
                        | ha_operators::provider_health_op::CircuitState::Degraded
                );
            (entry.clone(), recovered)
        };
        if recovered_from_impaired {
            self.last_healthy_recovery_notify_ms
                .store(now, std::sync::atomic::Ordering::Relaxed);
            self.provider_recovery_notify.notify_waiters();
        } else if ok {
            // Even when circuit remained Closed, a healthy inference proves the provider is live;
            // wake the recovery loop with a 5s debounce without taking L3 scheduler lock.
            let prev = self
                .last_healthy_recovery_notify_ms
                .load(std::sync::atomic::Ordering::Relaxed);
            if (prev == 0 || now.saturating_sub(prev) >= 5_000)
                && self
                    .last_healthy_recovery_notify_ms
                    .compare_exchange(
                        prev,
                        now,
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                    )
                    .is_ok()
            {
                self.provider_recovery_notify.notify_waiters();
            }
        }
        self.broadcast_update(
            "provider.health",
            json!({
                "providerId": updated.provider_id,
                "health": updated,
            }),
        );
        updated
    }

    pub fn provider_recovery_notify_for_test(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.provider_recovery_notify)
    }

    /// Returns `true` if the project has at least one enabled, authenticated, and currently
    /// routable provider suitable for `recovery_class`.
    /// Lock order: `L2 workspaces -> L6 provider` (never holds `provider` while taking `scheduler`).
    pub fn project_has_available_provider(
        &self,
        project_id: Option<&str>,
        failed_provider_id: Option<&str>,
        recovery_class: ha_types::ErrorRecoveryClass,
        now_ms: u64,
    ) -> bool {
        let ws_st = self.read_workspaces();
        let prov_st = self.read_provider();
        if prov_st.provider_pool.is_empty() {
            return self.config.provider_mode == "fake";
        }
        let routing = self.effective_provider_routing_for_project_in_state(
            &ws_st,
            &prov_st,
            project_id,
        );
        drop(ws_st);

        let mut candidates: Vec<String> = Vec::new();
        let mut push_unique = |raw: &str| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return;
            }
            let canon = canonical_provider_id(trimmed).to_string();
            if !candidates.iter().any(|c| c == &canon) {
                candidates.push(canon);
            }
        };
        if let Some(ref pid) = routing.default_provider {
            push_unique(pid);
        }
        if let Some(ref pid) = routing.default_fallback_provider {
            push_unique(pid);
        }
        for cfg in routing.subagent_defaults.values() {
            if let Some(ref pid) = cfg.provider {
                push_unique(pid);
            }
            if let Some(ref pid) = cfg.fallback_provider {
                push_unique(pid);
            }
        }
        for pid in &self.config.global_fallback_providers {
            push_unique(pid);
        }
        for (pid, entry) in &prov_st.provider_pool {
            if entry.enabled {
                push_unique(pid);
            }
        }

        let failed_canon = failed_provider_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(canonical_provider_id);
        let require_switch = recovery_class
            == ha_types::ErrorRecoveryClass::RecoverableWithProviderSwitch;

        for canon in candidates {
            let Some(entry) = prov_st
                .provider_pool
                .iter()
                .find(|(id, _)| canonical_provider_id(id) == canon)
                .map(|(_, e)| e)
            else {
                continue;
            };
            if !entry.enabled {
                continue;
            }
            if entry.kind == "codex-oauth" && self.load_codex_oauth_token(&entry.id).is_none() {
                continue;
            }
            if require_switch && failed_canon.is_some_and(|fp| fp == canon) {
                continue;
            }
            let routable = match prov_st.provider_health.get(&canon) {
                None => true,
                Some(h) => try_is_provider_routable(h, now_ms).unwrap_or(false),
            };
            if routable {
                return true;
            }
        }
        false
    }

    pub fn record_provider_failover_event(&self, from_provider_id: &str) {
        let canon = canonical_provider_id(from_provider_id).to_string();
        let mut st = self.write_provider();
        let entry = st
            .provider_health
            .entry(canon.clone())
            .or_insert_with(|| ProviderHealthState::new(&canon));
        entry.failover_count = entry.failover_count.saturating_add(1);
    }

    /// Global provider pool health tier (`Healthy` / `Degraded` / `Outage`).
    /// Always `Healthy` when no real providers are probed (e.g., `fake` test mode with empty health map).
    pub fn provider_pool_health_tier(&self) -> ProviderPoolHealthTier {
        let now = now_epoch_ms();
        let st = self.read_provider();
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
        let st = self.read_provider();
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
            let st = self.read_provider();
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
            let st = self.read_provider();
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
        let st = self.read_provider();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_rt() -> (std::path::PathBuf, Arc<KernelRuntime>) {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root()).join("tests")
            .join(format!("ph-cache-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("workspace")).expect("create temp ws");
        let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        cfg.agent_cwd = dir.join("workspace");
        (dir, KernelRuntime::new(cfg, false))
    }

    #[tokio::test]
    async fn prefix_warmup_barrier_elects_one_leader_and_recovers_on_drop() {
        let (dir, rt) = mk_rt();
        let (_tx, mut rx1) = tokio::sync::watch::channel(false);
        let (_tx2, mut rx2) = tokio::sync::watch::channel(false);
        let (_tx3, mut rx3) = tokio::sync::watch::channel(false);

        let mut leader = rt
            .acquire_prefix_warmup_gate(
                PrefixWarmupGateRequest {
                    provider_id: "rcc-10000",
                    model: "omlx/Qwen4",
                    project_scope: "proj-a",
                    role_tag: "worker",
                    task_id: "task-1",
                    is_first_step: true,
                    is_concurrent_subagent: true,
                },
                &mut rx1,
            )
            .await
            .expect("leader acquired");
        assert!(leader.is_leader);

        let rt2 = Arc::clone(&rt);
        let waiter2 = tokio::spawn(async move {
            let g = rt2
                .acquire_prefix_warmup_gate(
                PrefixWarmupGateRequest {
                    provider_id: "rcc-10000",
                    model: "omlx/Qwen4",
                    project_scope: "proj-a",
                    role_tag: "worker",
                    task_id: "task-2",
                    is_first_step: true,
                    is_concurrent_subagent: true,
                },
                &mut rx2,
            )
                .await
                .expect("waiter2 acquired");
            g.is_leader
        });

        let rt3 = Arc::clone(&rt);
        let waiter3 = tokio::spawn(async move {
            let g = rt3
                .acquire_prefix_warmup_gate(
                PrefixWarmupGateRequest {
                    provider_id: "rcc-10000",
                    model: "omlx/Qwen4",
                    project_scope: "proj-a",
                    role_tag: "worker",
                    task_id: "task-3",
                    is_first_step: true,
                    is_concurrent_subagent: true,
                },
                &mut rx3,
            )
                .await
                .expect("waiter3 acquired");
            g.is_leader
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!waiter2.is_finished(), "waiter2 must wait for cold leader");
        assert!(!waiter3.is_finished(), "waiter3 must wait for cold leader");

        // Leader warms prefix -> both siblings proceed immediately.
        leader.mark_warmed();
        drop(leader);
        let g2 = tokio::time::timeout(Duration::from_secs(2), waiter2)
            .await
            .expect("waiter2 timed out")
            .expect("waiter2 join");
        let g3 = tokio::time::timeout(Duration::from_secs(2), waiter3)
            .await
            .expect("waiter3 timed out")
            .expect("waiter3 join");
        assert!(!g2);
        assert!(!g3);

        // New cold key: leader drops WITHOUT warming -> waiting sibling takes over cleanly.
        let (_ta, mut rxa) = tokio::sync::watch::channel(false);
        let (_tb, mut rxb) = tokio::sync::watch::channel(false);
        let cold_leader = rt
            .acquire_prefix_warmup_gate(
                PrefixWarmupGateRequest {
                    provider_id: "rcc-10000",
                    model: "omlx/Qwen4",
                    project_scope: "proj-b",
                    role_tag: "worker",
                    task_id: "task-a",
                    is_first_step: true,
                    is_concurrent_subagent: true,
                },
                &mut rxa,
            )
            .await
            .expect("cold leader");
        assert!(cold_leader.is_leader);
        let rtb = Arc::clone(&rt);
        let next_waiter = tokio::spawn(async move {
            let g = rtb
                .acquire_prefix_warmup_gate(
                PrefixWarmupGateRequest {
                    provider_id: "rcc-10000",
                    model: "omlx/Qwen4",
                    project_scope: "proj-b",
                    role_tag: "worker",
                    task_id: "task-b",
                    is_first_step: true,
                    is_concurrent_subagent: true,
                },
                &mut rxb,
            )
                .await
                .expect("takeover");
            g.is_leader
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!next_waiter.is_finished());
        drop(cold_leader);
        let took_lead = tokio::time::timeout(Duration::from_secs(2), next_waiter)
            .await
            .expect("takeover timed out")
            .expect("takeover join");
        assert!(took_lead, "sibling must become leader when prior leader aborts");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn local_provider_defaults_to_max_inflight_4_while_proxy_stays_uncapped() {
        let (dir, rt) = mk_rt();
        let mk_entry = |id: &str, url: &str, label: &str, model: &str| ha_config::ProviderPoolEntry {
            id: id.into(),
            kind: "http".into(),
            label: Some(label.into()),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: Some(url.into()),
            api_key: None,
            profile: None,
            model: Some(model.into()),
            models: vec![],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: 90_000,
            max_tokens: 32_768,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        };
        rt.upsert_provider_pool_entry(mk_entry(
            "rcc-10000",
            "http://100.66.1.82:10000",
            "RCC 10000 (oMLX Qwen4 35B)",
            "omlx/Qwen4-35B-A3B-oQ8e-mtp",
        ))
        .expect("upsert rcc-10000");
        let mut rcc_responses_entry = mk_entry(
            "rcc-responses",
            "http://127.0.0.1:4444",
            "RCC Responses",
            "auto",
        );
        rcc_responses_entry.models = vec![
            "deepseek-v4.1-flash-1214".into(),
            "gpt-6.2-sol".into(),
            "mlx-community/Ideogram-4.6-dev-8bit".into(),
            "local-image.ideogram-4.6-dev-mlx-8bit".into(),
        ];
        rt.upsert_provider_pool_entry(rcc_responses_entry)
            .expect("upsert rcc-responses");

        // Local rcc-10000 caps at 4 by default.
        let mut local_permits = Vec::new();
        for i in 0..4 {
            let (_tx, mut rx) = tokio::sync::watch::channel(false);
            local_permits.push(
                rt.acquire_provider_congestion_permit("rcc-10000", &format!("t-{i}"), &mut rx)
                    .await
                    .expect("local permit"),
            );
        }
        let rt5 = Arc::clone(&rt);
        let (_tx5, mut rx5) = tokio::sync::watch::channel(false);
        let fifth = tokio::spawn(async move {
            rt5.acquire_provider_congestion_permit("rcc-10000", "t-5", &mut rx5)
                .await
                .is_some()
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!fifth.is_finished(), "5th concurrent local call must wait at cap=4");
        drop(local_permits.pop());
        assert!(tokio::time::timeout(Duration::from_secs(2), fifth)
            .await
            .expect("5th timed out")
            .expect("5th join"));
        drop(local_permits);

        // Cloud proxy rcc-responses stays uncapped (>4 simultaneously).
        let mut proxy_permits = Vec::new();
        for i in 0..6 {
            let (_tx, mut rx) = tokio::sync::watch::channel(false);
            proxy_permits.push(
                rt.acquire_provider_congestion_permit("rcc-responses", &format!("p-{i}"), &mut rx)
                    .await
                    .expect("proxy permit must admit immediately"),
            );
        }
        drop(proxy_permits);

        // Explicit maxInFlight = 2 overrides default 4.
        rt.set_provider_max_inflight("rcc-10000", Some(2))
            .expect("set cap 2");
        let (_ta, mut rxa) = tokio::sync::watch::channel(false);
        let (_tb, mut rxb) = tokio::sync::watch::channel(false);
        let p1 = rt
            .acquire_provider_congestion_permit("rcc-10000", "c-1", &mut rxa)
            .await
            .expect("c-1");
        let p2 = rt
            .acquire_provider_congestion_permit("rcc-10000", "c-2", &mut rxb)
            .await
            .expect("c-2");
        let rtc = Arc::clone(&rt);
        let (_tc, mut rxc) = tokio::sync::watch::channel(false);
        let third = tokio::spawn(async move {
            rtc.acquire_provider_congestion_permit("rcc-10000", "c-3", &mut rxc)
                .await
                .is_some()
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!third.is_finished(), "3rd concurrent local call must wait at cap=2");
        drop(p1);
        assert!(tokio::time::timeout(Duration::from_secs(2), third)
            .await
            .expect("3rd timed out")
            .expect("3rd join"));
        drop(p2);

        let _ = std::fs::remove_dir_all(dir);
    }
}

