//! S10 Provider Routing runtime Subject (`S10_PROVIDER_ROUTING`, layer `L0Base`).
//!
//! Pure provider/model/protocol selection (`S10_PROVIDER_SELECT`) and failover/probe
//! adjudication (`S10_PROVIDER_FAILOVER`) execute through `ha_operators::subjects::s10_provider_routing`.
//! Async OAuth token refresh, endpoint materialization, and probe execution remain in
//! `provider_router.rs` and `provider_health.rs`.

use crate::cluster::now_epoch_ms;
use crate::KernelRuntime;
use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use ha_operators::provider_health_op::{
    effective_circuit_state, is_provider_routable, CircuitState,
};
use ha_operators::provider_routing_op::role_routing_key_for_task;
use ha_operators::subjects::s10_provider_routing::{
    fallback_provider_meta_for_protocol, resolve_provider_transport_mode, s10_provider_failover,
    s10_provider_select,
};
use ha_types::{
    AdmittedProviderFailover, AdmittedProviderSelect, KernelError,
    ModelEndpointConfig, ProviderCandidateSpec, ProviderFailoverMode, ProviderFailoverRequest,
    ProviderRoutingContext, ProviderSelectMode, ProviderSelectRequest, ProviderSelectionSource,
    ProviderTransportMode, RoleRoutingSpec, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::{BTreeMap, HashSet};

fn collect_routing_inputs(
    rt: &KernelRuntime,
) -> (
    Option<String>,
    Option<String>,
    Vec<RoleRoutingSpec>,
    Vec<ProviderCandidateSpec>,
) {
    let (default_provider_id, default_model_id, role_defaults, pool_with_health) = {
        let st = rt.read_state();
        let role_defaults: Vec<RoleRoutingSpec> = st
            .subagent_defaults
            .iter()
            .map(|(role_key, cfg)| RoleRoutingSpec {
                role_key: role_key.clone(),
                provider: cfg.provider.clone(),
                model: cfg.model.clone(),
                effort: cfg.effort.clone(),
                fallback_provider: cfg.fallback_provider.clone(),
                fallback_model: cfg.fallback_model.clone(),
                fallback_providers: cfg.fallback_providers.clone(),
                failover_strategy: cfg.failover_strategy.clone(),
            })
            .collect();
        let pool_with_health: Vec<(ProviderPoolEntry, Option<_>)> = st
            .provider_pool
            .values()
            .map(|entry| {
                let canon = canonical_provider_id(&entry.id);
                let health = st
                    .provider_health
                    .get(canon)
                    .or_else(|| st.provider_health.get(&entry.id))
                    .cloned();
                (entry.clone(), health)
            })
            .collect();
        (
            st.default_provider_id.clone(),
            st.default_model_id.clone(),
            role_defaults,
            pool_with_health,
        )
    };

    let now = now_epoch_ms();
    let pool = pool_with_health
        .into_iter()
        .map(|(entry, health_opt)| {
            let oauth_authorized = resolve_provider_transport_mode(&entry.kind)
                != ProviderTransportMode::CodexOauth
                || rt.load_codex_oauth_token(&entry.id).is_some();
            let (circuit_routable, consecutive_failures, circuit_open, last_error) =
                match health_opt {
                    Some(h) => {
                        let routable = is_provider_routable(&h, now);
                        let open = matches!(effective_circuit_state(&h, now), Ok(CircuitState::Open));
                        (routable, h.consecutive_failures, open, h.last_error)
                    }
                    None => (true, 0, false, None),
                };
            ProviderCandidateSpec {
                id: entry.id,
                kind: entry.kind,
                enabled: entry.enabled,
                protocol: entry.protocol,
                base_url: entry.base_url,
                model: entry.model,
                models: entry.models,
                effort: entry.effort,
                prompt_mode: entry.prompt_mode,
                has_api_key: entry
                    .api_key
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false),
                oauth_authorized,
                circuit_routable,
                consecutive_failures,
                circuit_open,
                last_error,
            }
        })
        .collect();

    (default_provider_id, default_model_id, role_defaults, pool)
}

fn build_routing_context(
    rt: &KernelRuntime,
    task_role_key: Option<String>,
) -> (ProviderRoutingContext, Option<String>, Option<String>) {
    let (default_provider_id, default_model_id, role_defaults, pool) = collect_routing_inputs(rt);
    let ctx = ProviderRoutingContext {
        static_provider_ids: rt.config.providers.keys().cloned().collect(),
        global_fallback_providers: rt.config.global_fallback_providers.clone(),
        role_defaults,
        pool,
        task_role_key,
    };
    (ctx, default_provider_id, default_model_id)
}

/// Adjudicates one provider/model/protocol selection request through `S10_PROVIDER_SELECT`.
#[allow(clippy::too_many_arguments)]
pub fn admit_provider_select(
    rt: &KernelRuntime,
    mode: ProviderSelectMode,
    task: Option<&TaskSnapshot>,
    agent_key: Option<&str>,
    explicit_provider_id: Option<&str>,
    explicit_model_override: Option<&str>,
    allow_default_fallback: bool,
    require_enabled: bool,
    require_auth_and_circuit: bool,
) -> Result<AdmittedProviderSelect, String> {
    let task_role_key = task.map(|snap| role_routing_key_for_task(snap).to_string());
    let (ctx, default_provider_id, default_model_id) = build_routing_context(rt, task_role_key);
    let req = ProviderSelectRequest {
        mode,
        is_subagent: task.is_some_and(|t| t.subagent_role.is_some()),
        task_provider_id: task.and_then(|t| t.provider_id.clone()),
        task_model_override: task.and_then(|t| t.model_override.clone()),
        agent_key: agent_key.map(ToString::to_string),
        explicit_provider_id: explicit_provider_id.map(ToString::to_string),
        explicit_model_override: explicit_model_override.map(ToString::to_string),
        default_provider_id,
        default_model_id,
        default_endpoint: rt.config.default_endpoint.clone(),
        provider_mode: rt.config.provider_mode.clone(),
        allow_default_fallback,
        require_enabled,
        require_auth_and_circuit,
    };
    s10_provider_select().run(&ctx, req)
}

/// Adjudicates one provider failover & probe-policy request through `S10_PROVIDER_FAILOVER`.
pub fn admit_provider_failover(
    rt: &KernelRuntime,
    mode: ProviderFailoverMode,
    task: Option<&TaskSnapshot>,
    agent_key: Option<&str>,
    exclude_providers: &[String],
) -> Result<AdmittedProviderFailover, String> {
    let task_role_key = task.map(|snap| role_routing_key_for_task(snap).to_string());
    let (ctx, default_provider_id, default_model_id) = build_routing_context(rt, task_role_key);
    let req = ProviderFailoverRequest {
        mode,
        design_member_blocked: task.is_some_and(|t| t.is_design_member()),
        agent_key: agent_key.map(ToString::to_string),
        exclude_providers: exclude_providers.to_vec(),
        default_provider_id,
        default_model_id,
        provider_mode: rt.config.provider_mode.clone(),
    };
    s10_provider_failover().run(&ctx, req)
}

fn lookup_pool_entry_in_runtime(
    rt: &KernelRuntime,
    provider_id: &str,
) -> Option<ProviderPoolEntry> {
    let st = rt.read_state();
    st.provider_pool
        .get(provider_id)
        .or_else(|| st.provider_pool.get(canonical_provider_id(provider_id)))
        .cloned()
}

/// Materializes a concrete `(ModelEndpointConfig, provider_id, redacted_key_id)` from an
/// admitted `S10_PROVIDER_SELECT` plan, performing async OAuth refresh when required.
pub(crate) async fn materialize_admitted_endpoint(
    rt: &KernelRuntime,
    admitted: &AdmittedProviderSelect,
) -> Result<(ModelEndpointConfig, String, String), String> {
    match admitted.source {
        ProviderSelectionSource::PoolEntry => {
            let entry = lookup_pool_entry_in_runtime(rt, &admitted.selected_provider_id)
                .ok_or_else(|| {
                    format!(
                        "provider `{}` disappeared from provider pool",
                        admitted.selected_provider_id
                    )
                })?;
            let model = admitted
                .selected_model
                .clone()
                .ok_or_else(|| format!("provider `{}` resolved without model", entry.id))?;
            let base_url = admitted
                .resolved_base_url
                .clone()
                .unwrap_or_else(|| rt.config.default_endpoint.base_url.clone());

            match admitted.transport_mode {
                ProviderTransportMode::CodexOauth => {
                    let token = rt.get_fresh_codex_oauth_token(&entry.id).await?;
                    let account_id = token.account_id.clone().ok_or_else(|| {
                        format!(
                            "Codex OAuth provider '{}' 的令牌缺少 chatgpt_account_id，请重新授权。",
                            entry.id
                        )
                    })?;
                    let mut extra_headers = entry.headers.clone();
                    extra_headers.insert("chatgpt-account-id".to_string(), account_id.clone());
                    let key_id = ha_operators::stats_op::redact_key_identifier(
                        &entry.kind,
                        None,
                        Some(&account_id),
                    );
                    Ok((
                        ModelEndpointConfig {
                            protocol: admitted.wire_protocol,
                            base_url,
                            api_key: Some(token.access_token),
                            model,
                            timeout_ms: entry.timeout_ms.or(rt.config.default_endpoint.timeout_ms),
                            first_response_timeout_ms: entry.first_response_timeout_ms,
                            extra_headers,
                            reasoning_effort: admitted.effective_effort.clone(),
                        },
                        entry.id,
                        key_id,
                    ))
                }
                ProviderTransportMode::AgyCli | ProviderTransportMode::PiCli => {
                    let key_id =
                        ha_operators::stats_op::redact_key_identifier(&entry.kind, None, None);
                    Ok((
                        ModelEndpointConfig {
                            protocol: admitted.wire_protocol,
                            base_url,
                            api_key: None,
                            model,
                            timeout_ms: entry.timeout_ms,
                            first_response_timeout_ms: entry.first_response_timeout_ms,
                            extra_headers: BTreeMap::new(),
                            reasoning_effort: admitted.effective_effort.clone(),
                        },
                        entry.id,
                        key_id,
                    ))
                }
                ProviderTransportMode::HttpEndpoint => {
                    let key_id = ha_operators::stats_op::redact_key_identifier(
                        &entry.kind,
                        entry.api_key.as_deref(),
                        None,
                    );
                    Ok((
                        ModelEndpointConfig {
                            protocol: admitted.wire_protocol,
                            base_url,
                            api_key: entry.api_key,
                            model,
                            timeout_ms: entry.timeout_ms.or(rt.config.default_endpoint.timeout_ms),
                            first_response_timeout_ms: entry.first_response_timeout_ms,
                            extra_headers: entry.headers,
                            reasoning_effort: admitted.effective_effort.clone(),
                        },
                        entry.id,
                        key_id,
                    ))
                }
            }
        }
        ProviderSelectionSource::StaticConfigProvider => {
            let lookup_id = admitted
                .static_config_lookup_id
                .as_deref()
                .unwrap_or(&admitted.selected_provider_id);
            let ep = rt
                .config
                .providers
                .get(lookup_id)
                .or_else(|| rt.config.providers.get(canonical_provider_id(lookup_id)))
                .cloned()
                .unwrap_or_else(|| rt.config.default_endpoint.clone());
            let (_, fallback_kind) = fallback_provider_meta_for_protocol(ep.protocol);
            let acct = ep.extra_headers.get("chatgpt-account-id").map(String::as_str);
            let key_id = ha_operators::stats_op::redact_key_identifier(
                fallback_kind,
                ep.api_key.as_deref(),
                acct,
            );
            Ok((ep, admitted.selected_provider_id.clone(), key_id))
        }
        ProviderSelectionSource::DefaultEndpointFallback => {
            let ep = rt.config.default_endpoint.clone();
            let key_id = if admitted.mode == ProviderSelectMode::Intake {
                "no-key".to_string()
            } else {
                let (_, fallback_kind) = fallback_provider_meta_for_protocol(ep.protocol);
                let acct = ep.extra_headers.get("chatgpt-account-id").map(String::as_str);
                ha_operators::stats_op::redact_key_identifier(
                    fallback_kind,
                    ep.api_key.as_deref(),
                    acct,
                )
            };
            Ok((ep, admitted.selected_provider_id.clone(), key_id))
        }
    }
}

/// Authoritative S10 runtime Task endpoint resolver backed by `S10_PROVIDER_SELECT`.
pub async fn resolve_live_task_endpoint_via_chip(
    rt: &KernelRuntime,
    snap: &TaskSnapshot,
) -> Result<(ModelEndpointConfig, String, String), String> {
    let admitted = admit_provider_select(
        rt,
        ProviderSelectMode::TaskTurn,
        Some(snap),
        None,
        None,
        None,
        false,
        true,
        false,
    )?;
    materialize_admitted_endpoint(rt, &admitted).await
}

/// Authoritative S10 runtime Intake endpoint resolver backed by `S10_PROVIDER_SELECT`.
pub async fn resolve_live_intake_endpoint_via_chip(
    rt: &KernelRuntime,
    agent_key: &str,
) -> Result<(ModelEndpointConfig, String, String), String> {
    let admitted = admit_provider_select(
        rt,
        ProviderSelectMode::Intake,
        None,
        Some(agent_key),
        None,
        None,
        true,
        false,
        false,
    )?;
    match materialize_admitted_endpoint(rt, &admitted).await {
        Ok(resolved) => Ok(resolved),
        Err(_)
            if admitted.source == ProviderSelectionSource::PoolEntry
                && admitted.transport_mode == ProviderTransportMode::CodexOauth
                && (rt.config.provider_mode == "fake"
                    || !rt.config.default_endpoint.base_url.trim().is_empty()) =>
        {
            let fallback_pid = rt
                .read_state()
                .default_provider_id
                .clone()
                .unwrap_or_else(|| "default".into());
            Ok((
                rt.config.default_endpoint.clone(),
                fallback_pid,
                "no-key".to_string(),
            ))
        }
        Err(_)
            if admitted.source == ProviderSelectionSource::PoolEntry
                && admitted.transport_mode == ProviderTransportMode::CodexOauth =>
        {
            Err("未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string())
        }
        Err(err) => Err(err),
    }
}

async fn resolve_fallback_task_endpoint_via_chip(
    rt: &KernelRuntime,
    snap: &TaskSnapshot,
    provider_id: &str,
    model_override: Option<String>,
) -> Result<(ModelEndpointConfig, String, String), String> {
    let task_role_key = Some(
        ha_operators::provider_routing_op::role_routing_key_for_task_with_subagent(snap, false)
            .to_string(),
    );
    let (ctx, default_provider_id, default_model_id) = build_routing_context(rt, task_role_key);
    let admitted = s10_provider_select().run(
        &ctx,
        ProviderSelectRequest {
            mode: ProviderSelectMode::TaskTurn,
            is_subagent: false,
            task_provider_id: Some(provider_id.to_string()),
            task_model_override: model_override,
            agent_key: None,
            explicit_provider_id: None,
            explicit_model_override: None,
            default_provider_id,
            default_model_id,
            default_endpoint: rt.config.default_endpoint.clone(),
            provider_mode: rt.config.provider_mode.clone(),
            allow_default_fallback: false,
            require_enabled: true,
            require_auth_and_circuit: false,
        },
    )?;
    materialize_admitted_endpoint(rt, &admitted).await
}

/// Authoritative S10 runtime Task failover resolver backed by `S10_PROVIDER_FAILOVER` + `S10_PROVIDER_SELECT`.
pub async fn resolve_next_fallback_via_chip(
    rt: &KernelRuntime,
    snap: &TaskSnapshot,
    tried_providers: &mut HashSet<String>,
) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
    let exclude: Vec<String> = tried_providers.iter().cloned().collect();
    let failover = admit_provider_failover(
        rt,
        ProviderFailoverMode::TaskRoleFallback,
        Some(snap),
        None,
        &exclude,
    )?;
    if failover.design_member_blocked {
        return Ok(None);
    }
    for cand in failover.candidates {
        match resolve_fallback_task_endpoint_via_chip(rt, snap, &cand.provider_id, cand.model).await {
            Ok(resolved) => return Ok(Some(resolved)),
            Err(e) => match failover.on_resolve_error {
                ha_types::FallbackResolutionErrorAction::SkipCandidateAndContinue => {
                    tried_providers.insert(cand.provider_id);
                    continue;
                }
                ha_types::FallbackResolutionErrorAction::ReturnError => return Err(e),
            },
        }
    }
    Ok(None)
}

/// Authoritative S10 runtime ordered healthy Task failover resolver backed by `S10_PROVIDER_FAILOVER`.
pub async fn resolve_next_healthy_task_fallback_via_chip(
    rt: &KernelRuntime,
    snap: &TaskSnapshot,
    exclude_providers: &[String],
) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
    let failover = admit_provider_failover(
        rt,
        ProviderFailoverMode::OrderedHealthyTaskChain,
        Some(snap),
        None,
        exclude_providers,
    )?;
    if failover.design_member_blocked {
        return Ok(None);
    }
    for cand in failover
        .candidates
        .iter()
        .filter(|c| c.auth_and_probe_routable)
        .chain(
            failover
                .candidates
                .iter()
                .filter(|c| !c.auth_and_probe_routable),
        )
    {
        let resolved =
            resolve_fallback_task_endpoint_via_chip(rt, snap, &cand.provider_id, cand.model.clone())
                .await;
        match resolved {
            Ok(endpoint_meta) => {
                // Keep auth gating strict: never fall back to an unauthenticated CodexOauth candidate.
                if cand.auth_and_probe_routable
                    || lookup_pool_entry_in_runtime(rt, &cand.provider_id).is_none_or(|e| {
                        resolve_provider_transport_mode(&e.kind) != ProviderTransportMode::CodexOauth
                    })
                    || rt.load_codex_oauth_token(&cand.provider_id).is_some()
                {
                    return Ok(Some(endpoint_meta));
                }
            }
            Err(error) => {
                eprintln!(
                    "provider fallback endpoint {} could not resolve: {error}",
                    cand.provider_id
                );
            }
        }
    }
    Ok(None)
}

/// Authoritative S10 runtime ordered healthy Intake failover resolver backed by `S10_PROVIDER_FAILOVER` + `S10_PROVIDER_SELECT`.
pub async fn resolve_next_healthy_intake_fallback_via_chip(
    rt: &KernelRuntime,
    agent_key: &str,
    exclude_providers: &[String],
) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
    let failover = admit_provider_failover(
        rt,
        ProviderFailoverMode::OrderedHealthyIntakeChain,
        None,
        Some(agent_key),
        exclude_providers,
    )?;
    for cand in failover
        .candidates
        .iter()
        .filter(|c| c.auth_and_probe_routable)
        .chain(
            failover
                .candidates
                .iter()
                .filter(|c| !c.auth_and_probe_routable),
        )
    {
        let admitted = admit_provider_select(
            rt,
            ProviderSelectMode::ExplicitCandidate,
            None,
            Some(&failover.role_key),
            Some(&cand.provider_id),
            cand.model.as_deref(),
            false,
            true,
            false,
        );
        match admitted {
            Ok(plan) => match materialize_admitted_endpoint(rt, &plan).await {
                Ok(resolved) => return Ok(Some(resolved)),
                Err(error) => {
                    eprintln!(
                        "intake fallback endpoint {} could not resolve: {error}",
                        cand.provider_id
                    );
                }
            },
            Err(error) => {
                eprintln!(
                    "intake fallback endpoint {} could not resolve: {error}",
                    cand.provider_id
                );
            }
        }
    }
    Ok(None)
}

/// Authoritative S10 runtime auth & circuit eligibility check backed by `S10_PROVIDER_SELECT`.
pub fn is_provider_auth_and_probe_routable_via_chip(
    rt: &KernelRuntime,
    provider_id: &str,
) -> bool {
    admit_provider_select(
        rt,
        ProviderSelectMode::RoutingValidation,
        None,
        None,
        Some(provider_id),
        None,
        false,
        true,
        false,
    )
    .map(|admitted| admitted.auth_and_probe_routable)
    .unwrap_or(false)
}

/// Authoritative S10 runtime default pool provider selector backed by `S10_PROVIDER_SELECT`.
pub fn resolve_first_routable_default_via_chip(rt: &KernelRuntime) -> Option<ProviderPoolEntry> {
    let admitted = admit_provider_select(
        rt,
        ProviderSelectMode::DefaultPoolOnly,
        None,
        None,
        None,
        None,
        false,
        false,
        true,
    )
    .ok()?;
    lookup_pool_entry_in_runtime(rt, &admitted.selected_provider_id)
}

/// Authoritative S10 runtime routing config validator backed by `S10_PROVIDER_SELECT`.
pub fn validate_provider_routing_via_chip(
    rt: &KernelRuntime,
    default_provider: Option<&str>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
) -> Result<Vec<String>, KernelError> {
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

    let mut warnings = Vec::new();
    for pid in target_pids {
        let admitted = admit_provider_select(
            rt,
            ProviderSelectMode::RoutingValidation,
            None,
            None,
            Some(&pid),
            None,
            false,
            true,
            false,
        )
        .map_err(KernelError::Invalid)?;
        if let Some(warning) = admitted.health_warning {
            warnings.push(warning);
        }
    }
    Ok(warnings)
}
