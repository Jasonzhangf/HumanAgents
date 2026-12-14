use super::*;
use ha_types::{CompressedCheckpoint, FileChangeRecord, ModelEndpointConfig, ProviderProtocol};
use ha_operators::codex_oauth_op::CODEX_DEFAULT_BASE_URL;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderProtocolWireRow {
    wire: &'static str,
    protocol: ProviderProtocol,
    fallback_provider_id: &'static str,
    fallback_kind: &'static str,
}

// @table:protocols object=ProviderProtocolWire module=provider-router
const PROVIDER_PROTOCOL_WIRE_TABLE: &[ProviderProtocolWireRow] = &[
    ProviderProtocolWireRow {
        wire: "anthropic",
        protocol: ProviderProtocol::Anthropic,
        fallback_provider_id: "rcc-anthropic",
        fallback_kind: "http",
    },
    ProviderProtocolWireRow {
        wire: "codex-responses",
        protocol: ProviderProtocol::CodexResponses,
        fallback_provider_id: "codex-oauth",
        fallback_kind: "codex-oauth",
    },
    ProviderProtocolWireRow {
        wire: "responses",
        protocol: ProviderProtocol::Responses,
        fallback_provider_id: "rcc-responses",
        fallback_kind: "http",
    },
];

fn resolve_wire_protocol(wire: Option<&str>, default_protocol: ProviderProtocol) -> ProviderProtocol {
    wire.map(str::trim)
        .and_then(|w| appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_TABLE, |r| r.wire == w)
            .expect("unambiguous wire protocol"))
        .map(|r| r.protocol)
        .unwrap_or(default_protocol)
}

fn fallback_provider_meta_for_protocol(protocol: ProviderProtocol) -> (&'static str, &'static str) {
    appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_TABLE, |r| r.protocol == protocol)
        .expect("unambiguous provider protocol")
        .map(|r| (r.fallback_provider_id, r.fallback_kind))
        .expect("registered provider protocol")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderTransportMode {
    CodexOauth,
    AgyCli,
    HttpEndpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderTransportRow {
    kind: &'static str,
    mode: ProviderTransportMode,
}

// @table:protocols object=ProviderTransport module=provider-router
const PROVIDER_TRANSPORT_TABLE: &[ProviderTransportRow] = &[
    ProviderTransportRow {
        kind: "codex-oauth",
        mode: ProviderTransportMode::CodexOauth,
    },
    ProviderTransportRow {
        kind: "agy",
        mode: ProviderTransportMode::AgyCli,
    },
    ProviderTransportRow {
        kind: "http",
        mode: ProviderTransportMode::HttpEndpoint,
    },
];

fn resolve_provider_transport_mode(kind: &str) -> ProviderTransportMode {
    let trimmed = kind.trim();
    appsdk_table_engine::find_rule(PROVIDER_TRANSPORT_TABLE, |r| r.kind == trimmed)
        .expect("unambiguous provider transport")
        .map(|r| r.mode)
        .unwrap_or(ProviderTransportMode::HttpEndpoint)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FallbackResolutionErrorAction {
    SkipCandidateAndContinue,
    ReturnError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FallbackProbePolicyRule {
    is_ceo: bool,
    max_probes: usize,
    on_resolve_error: FallbackResolutionErrorAction,
}

// @table:decisions object=FallbackProbePolicy module=provider-router
const FALLBACK_PROBE_POLICY_TABLE: &[FallbackProbePolicyRule] = &[
    FallbackProbePolicyRule {
        is_ceo: true,
        max_probes: 16,
        on_resolve_error: FallbackResolutionErrorAction::SkipCandidateAndContinue,
    },
    FallbackProbePolicyRule {
        is_ceo: false,
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
];

fn resolve_fallback_probe_policy_with_rules(
    rules: &[FallbackProbePolicyRule],
    role_key: &str,
) -> Result<FallbackProbePolicyRule, &'static str> {
    let is_ceo = role_key == "ceo";
    appsdk_table_engine::find_rule(rules, |r| r.is_ceo == is_ceo)?
        .copied()
        .ok_or("TABLE_NO_MATCH")
}

fn resolve_fallback_probe_policy(role_key: &str) -> Result<FallbackProbePolicyRule, &'static str> {
    resolve_fallback_probe_policy_with_rules(FALLBACK_PROBE_POLICY_TABLE, role_key)
}

impl KernelRuntime {
    pub fn get_provider_pool_config(&self) -> Value {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let pool: Vec<Value> = st
            .provider_pool
            .values()
            .map(|e| {
                let oauth_status = if e.kind == "codex-oauth" {
                    Some(self.codex_oauth_status(&e.id))
                } else {
                    None
                };
                json!({
                    "id": e.id,
                    "kind": e.kind,
                    "label": e.label,
                    "enabled": e.enabled,
                    "protocol": e.protocol,
                    "baseUrl": e.base_url,
                    "hasApiKey": e.api_key.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false),
                    "model": e.model,
                    "models": e.models,
                    "headers": e.headers,
                    "effort": e.effort,
                    "promptMode": e.prompt_mode,
                    "timeoutMs": e.timeout_ms,
                    "firstResponseTimeoutMs": e.first_response_timeout_ms,
                    "oauthStatus": oauth_status,
                })
            })
            .collect();
        let default_provider = st
            .default_provider_id
            .as_deref()
            .map(ha_config::canonical_provider_id)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                fallback_provider_meta_for_protocol(self.config.default_endpoint.protocol)
                    .0
                    .to_string()
            });
        let default_model = st
            .default_model_id
            .clone()
            .unwrap_or_else(|| self.config.default_endpoint.model.clone());
        json!({
            "ok": true,
            "configPath": self.config.data_root.join("config.toml").display().to_string(),
            "defaultProvider": default_provider,
            "defaultModel": default_model,
            "defaultFirstResponseTimeoutMs": ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            "hasLocalCodexAuth": codex_oauth::has_local_codex_auth_file(),
            "pool": pool,
            "subagentDefaults": st.subagent_defaults,
        })
    }

    pub fn upsert_provider_pool_entry(
        &self,
        entry: ha_config::ProviderPoolEntry,
    ) -> Result<Value, KernelError> {
        let saved = ha_config::upsert_provider_in_config_toml(&self.config.data_root, &entry)
            .map_err(KernelError::Invalid)?;
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.insert(saved.id.clone(), saved);
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    pub fn delete_provider_pool_entry(&self, provider_id: &str) -> Result<Value, KernelError> {
        let _ = ha_config::delete_provider_from_config_toml(&self.config.data_root, provider_id)
            .map_err(KernelError::Invalid)?;
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.remove(provider_id.trim());
            if st.default_provider_id.as_deref() == Some(provider_id.trim()) {
                st.default_provider_id = None;
            }
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    pub fn update_provider_defaults(
        &self,
        default_provider: Option<String>,
        default_model: Option<String>,
        subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<Value, KernelError> {
        ha_config::update_provider_defaults_in_config_toml(
            &self.config.data_root,
            default_provider.as_deref(),
            default_model.as_deref(),
            &subagent_defaults,
        )
        .map_err(KernelError::Invalid)?;
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(dp) = default_provider {
                let t = dp.trim();
                st.default_provider_id = if t.is_empty() { None } else { Some(t.to_string()) };
            }
            if let Some(dm) = default_model {
                let t = dm.trim();
                st.default_model_id = if t.is_empty() { None } else { Some(t.to_string()) };
            }
            for (role, cfg) in subagent_defaults {
                if cfg.provider.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.model.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.effort.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.fallback_provider.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.fallback_model.as_deref().map(str::trim).unwrap_or("").is_empty()
                {
                    st.subagent_defaults.remove(&role);
                } else {
                    st.subagent_defaults.insert(role, cfg);
                }
            }
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    fn role_routing_key_for_task(snap: &TaskSnapshot) -> &'static str {
        ha_operators::provider_routing_op::role_routing_key_for_task(snap)
    }

    /// Resolves the next untried backup endpoint for a task's role.
    /// For `ceo`, walks through ALL enabled providers across role configs and `provider_pool`
    /// as emergency backups, skipping any candidate whose endpoint fails to resolve.
    pub async fn resolve_next_fallback_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
        tried_providers: &mut std::collections::HashSet<String>,
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        if snap.is_design_member() {
            return Ok(None);
        }
        let role_key = Self::role_routing_key_for_task(snap);
        let probe_policy = resolve_fallback_probe_policy(role_key)
            .map_err(|code| format!("fallback probe policy table error: {code}"))?;
        for _ in 0..probe_policy.max_probes {
            let fallback_spec = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                ha_operators::provider_routing_op::resolve_next_fallback_provider_spec(
                    role_key,
                    tried_providers,
                    &st.subagent_defaults,
                    &st.provider_pool,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                )
            };
            let Some((fb_provider, fb_model)) = fallback_spec else {
                return Ok(None);
            };
            let mut alt_snap = snap.clone();
            alt_snap.subagent_role = None;
            alt_snap.provider_id = Some(fb_provider.clone());
            alt_snap.model_override = fb_model;
            match self.resolve_live_endpoint_with_meta_for_task(&alt_snap).await {
                Ok((ep, pid, key_id)) => return Ok(Some((ep, pid, key_id))),
                Err(e) => match probe_policy.on_resolve_error {
                    FallbackResolutionErrorAction::SkipCandidateAndContinue => {
                        tried_providers.insert(fb_provider);
                        continue;
                    }
                    FallbackResolutionErrorAction::ReturnError => return Err(e),
                },
            }
        }
        Ok(None)
    }

    /// Shared table-driven endpoint compiler for any `ProviderPoolEntry` (`codex-oauth`, `agy`, `http`).
    /// Single point of construction for `ModelEndpointConfig` + `(provider_id, redacted_key_id)` across
    /// Two-Tier Intake and Task Execution.
    pub(crate) async fn build_endpoint_from_pool_entry(
        &self,
        entry: &ha_config::ProviderPoolEntry,
        chosen_model: Option<String>,
        effective_effort: Option<String>,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        let primary_model = chosen_model
            .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
            .or_else(|| entry.models.first().cloned());

        match resolve_provider_transport_mode(&entry.kind) {
            ProviderTransportMode::CodexOauth => {
                let token = self.get_fresh_codex_oauth_token(&entry.id).await?;
                let account_id = token.account_id.clone().ok_or_else(|| {
                    format!(
                        "Codex OAuth provider '{}' 的令牌缺少 chatgpt_account_id，请重新授权。",
                        entry.id
                    )
                })?;
                let mut extra_headers = entry.headers.clone();
                extra_headers.insert("chatgpt-account-id".to_string(), account_id.clone());
                let model = primary_model.ok_or_else(|| {
                    format!(
                        "Codex OAuth provider '{}' 未配置默认模型（model / models 为空），拒绝回退到硬编码模型。",
                        entry.id
                    )
                })?;
                let base_url = entry
                    .base_url
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.to_string());
                let key_id = ha_operators::stats_op::redact_key_identifier(
                    &entry.kind,
                    None,
                    Some(&account_id),
                );
                Ok((
                    ModelEndpointConfig {
                        protocol: ProviderProtocol::CodexResponses,
                        base_url,
                        api_key: Some(token.access_token),
                        model,
                        timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                        first_response_timeout_ms: entry.first_response_timeout_ms,
                        extra_headers,
                        reasoning_effort: effective_effort,
                    },
                    entry.id.clone(),
                    key_id,
                ))
            }
            ProviderTransportMode::AgyCli => {
                let model = primary_model.ok_or_else(|| {
                    format!(
                        "AGY provider '{}' 未配置模型，请先拉取 `agy models` 并选择模型",
                        entry.id
                    )
                })?;
                let pm = entry
                    .prompt_mode
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("humanagent");
                let agy_eff = effective_effort
                    .as_deref()
                    .and_then(ha_operators::provider_routing_op::map_agy_thinking_effort);
                let base_url = match agy_eff {
                    Some(eff) => format!("agy://{pm}?effort={eff}"),
                    None => format!("agy://{pm}"),
                };
                let key_id = ha_operators::stats_op::redact_key_identifier(&entry.kind, None, None);
                Ok((
                    ModelEndpointConfig {
                        protocol: ProviderProtocol::Responses,
                        base_url,
                        api_key: None,
                        model,
                        timeout_ms: entry.timeout_ms,
                        first_response_timeout_ms: entry.first_response_timeout_ms,
                        extra_headers: BTreeMap::new(),
                        reasoning_effort: agy_eff.map(ToString::to_string),
                    },
                    entry.id.clone(),
                    key_id,
                ))
            }
            ProviderTransportMode::HttpEndpoint => {
                let protocol = resolve_wire_protocol(
                    entry.protocol.as_deref(),
                    self.config.default_endpoint.protocol,
                );
                let base_url = entry
                    .base_url
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self.config.default_endpoint.base_url.clone());
                if base_url.trim().is_empty() && self.config.provider_mode != "fake" {
                    return Err(format!(
                        "Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                        entry.id
                    ));
                }
                let model = primary_model
                    .unwrap_or_else(|| self.config.default_endpoint.model.clone());
                let key_id = ha_operators::stats_op::redact_key_identifier(
                    &entry.kind,
                    entry.api_key.as_deref(),
                    None,
                );
                Ok((
                    ModelEndpointConfig {
                        protocol,
                        base_url,
                        api_key: entry.api_key.clone(),
                        model,
                        timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                        first_response_timeout_ms: entry.first_response_timeout_ms,
                        extra_headers: entry.headers.clone(),
                        reasoning_effort: effective_effort,
                    },
                    entry.id.clone(),
                    key_id,
                ))
            }
        }
    }

    /// Resolves the live provider endpoint for Two-Tier Intake (`ceo` / `explicit`) directly from
    /// live `provider_pool` + `subagent_defaults` + `default_provider_id`, ensuring intake never
    /// falls back to stale `127.0.0.1:4444` or unauthenticated `codex-oauth`.
    pub async fn resolve_live_intake_endpoint_with_meta(
        &self,
        agent_key: &str,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        let role_key = if ha_types::ConsoleAgentRole::from_agent_key(agent_key)
            == ha_types::ConsoleAgentRole::Ceo
        {
            "ceo"
        } else {
            "explicit"
        };
        let (candidate_entry, chosen_model, role_cfg_cloned) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let role_cfg = ha_operators::provider_routing_op::resolve_role_default_config(
                role_key,
                &st.subagent_defaults,
            );
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let role_model = role_cfg
                .and_then(|c| c.model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let effective_pid = role_provider.or_else(|| {
                st.default_provider_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            let found = effective_pid.and_then(|pid| {
                st.provider_pool
                    .get(pid)
                    .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid)))
                    .cloned()
            });
            let model = found.as_ref().and_then(|entry| {
                ha_operators::provider_routing_op::resolve_model_for_provider_entry(
                    entry,
                    None,
                    role_model.as_deref(),
                    role_provider,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                    None,
                )
            });
            (found, model, role_cfg.cloned())
        };

        let entry_opt = match candidate_entry {
            Some(e) => Some((e, chosen_model)),
            None => self.resolve_first_routable_default_provider().map(|e| {
                let m = e
                    .model
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| e.models.first().cloned());
                (e, m)
            }),
        };

        if let Some((entry, model_opt)) = entry_opt {
            let effective_effort =
                ha_operators::provider_routing_op::resolve_effective_thinking_effort(
                    role_key,
                    role_cfg_cloned.as_ref(),
                    &entry,
                );
            match self
                .build_endpoint_from_pool_entry(&entry, model_opt, effective_effort)
                .await
            {
                Ok(resolved) => return Ok(resolved),
                Err(err)
                    if resolve_provider_transport_mode(&entry.kind)
                        != ProviderTransportMode::CodexOauth =>
                {
                    return Err(err);
                }
                Err(_) => {}
            }
        }

        if self.config.provider_mode == "fake"
            || !self.config.default_endpoint.base_url.trim().is_empty()
        {
            let fallback_pid = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .default_provider_id
                .clone()
                .unwrap_or_else(|| "default".into());
            return Ok((
                self.config.default_endpoint.clone(),
                fallback_pid,
                "no-key".to_string(),
            ));
        }

        Err("未配置全局默认 Provider（或当前配置未通过 Probe 检测），请在系统设置中配置全局默认 Provider 并完成 Probe 验证。".to_string())
    }

    /// Resolves the next healthy fallback endpoint for Two-Tier Intake from the ordered
    /// fallback chain, skipping any provider already in `exclude_providers`.
    pub async fn resolve_next_healthy_intake_fallback_endpoint(
        &self,
        agent_key: &str,
        exclude_providers: &[String],
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        let role_key = if ha_types::ConsoleAgentRole::from_agent_key(agent_key)
            == ha_types::ConsoleAgentRole::Ceo
        {
            "ceo"
        } else {
            "explicit"
        };
        let now = crate::cluster::now_epoch_ms();
        let (chain, role_cfg_cloned) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let chain = ha_operators::provider_health_op::resolve_ordered_fallback_chain(
                role_key,
                exclude_providers,
                &st.subagent_defaults,
                &st.provider_pool,
                &self.config.global_fallback_providers,
                st.default_provider_id.as_deref(),
                st.default_model_id.as_deref(),
                &st.provider_health,
                now,
            );
            let role_cfg = ha_operators::provider_routing_op::resolve_role_default_config(
                role_key,
                &st.subagent_defaults,
            )
            .cloned();
            (chain, role_cfg)
        };
        for (fb_provider, fb_model) in chain {
            if !self.is_provider_auth_and_probe_routable(&fb_provider) {
                continue;
            }
            let entry_opt = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.provider_pool
                    .get(&fb_provider)
                    .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(&fb_provider)))
                    .cloned()
            };
            let Some(entry) = entry_opt else {
                continue;
            };
            let effective_effort =
                ha_operators::provider_routing_op::resolve_effective_thinking_effort(
                    role_key,
                    role_cfg_cloned.as_ref(),
                    &entry,
                );
            match self
                .build_endpoint_from_pool_entry(&entry, fb_model, effective_effort)
                .await
            {
                Ok(resolved) => return Ok(Some(resolved)),
                Err(error) => {
                    eprintln!("intake fallback endpoint {fb_provider} could not resolve: {error}");
                }
            }
        }
        Ok(None)
    }

    /// Single authoritative live endpoint resolver returning `(ModelEndpointConfig, provider_id, redacted_key_id)`.
    pub async fn resolve_live_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        let role_key = Self::role_routing_key_for_task(snap);

        let (entry_opt, effective_pid_opt, chosen_model, role_cfg_cloned) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let role_cfg = ha_operators::provider_routing_op::resolve_role_default_config(
                role_key,
                &st.subagent_defaults,
            );
            let role_model = role_cfg
                .and_then(|c| c.model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let snap_provider = snap
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            // Framework-Forced Role Binding: subagent roles (planner / reviewer / worker) strictly
            // follow configured role provider over ad-hoc providerId.
            let effective_pid = (if snap.subagent_role.is_some() {
                role_provider.or(snap_provider)
            } else {
                snap_provider.or(role_provider)
            })
            .or_else(|| {
                st.default_provider_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });

            let found = effective_pid.and_then(|pid| {
                st.provider_pool
                    .get(pid)
                    .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid)))
                    .cloned()
            });
            let resolved_model = found.as_ref().and_then(|entry| {
                ha_operators::provider_routing_op::resolve_model_for_provider_entry(
                    entry,
                    snap.model_override.as_deref(),
                    role_model.as_deref(),
                    role_provider,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                    snap_provider,
                )
            });
            (
                found,
                effective_pid.map(ha_config::canonical_provider_id).map(ToString::to_string),
                resolved_model,
                role_cfg.cloned(),
            )
        };

        let Some(entry) = entry_opt else {
            if self.config.provider_mode != "fake"
                && self.config.default_endpoint.base_url.trim().is_empty()
            {
                return Err("未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string());
            }
            let ep = snap
                .provider_id
                .as_deref()
                .and_then(|pid| {
                    self.config
                        .providers
                        .get(pid)
                        .or_else(|| self.config.providers.get(ha_config::canonical_provider_id(pid)))
                })
                .cloned()
                .unwrap_or_else(|| self.config.default_endpoint.clone());
            let (fallback_pid, fallback_kind) = fallback_provider_meta_for_protocol(ep.protocol);
            let provider_id = effective_pid_opt.unwrap_or_else(|| fallback_pid.to_string());
            let acct = ep.extra_headers.get("chatgpt-account-id").map(String::as_str);
            let key_id = ha_operators::stats_op::redact_key_identifier(
                fallback_kind,
                ep.api_key.as_deref(),
                acct,
            );
            return Ok((ep, provider_id, key_id));
        };

        if !entry.enabled {
            return Err(format!("Provider '{}' 已被停用，请在系统设置中启用或切换默认 Provider。", entry.id));
        }

        let effective_effort =
            ha_operators::provider_routing_op::resolve_effective_thinking_effort(
                role_key,
                role_cfg_cloned.as_ref(),
                &entry,
            );

        self.build_endpoint_from_pool_entry(&entry, chosen_model, effective_effort)
            .await
    }

    /// Single authoritative live endpoint resolver for any task turn.
    pub async fn resolve_live_endpoint_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<ModelEndpointConfig, String> {
        self.resolve_live_endpoint_with_meta_for_task(snap)
            .await
            .map(|(ep, _, _)| ep)
    }
    /// Unified closed-loop terminal failure escalation operator.
    /// Guarantees that ANY unrecovered error (provider resolution failure, exhausted retries after failover,
    /// consecutive empty responses, or unexpected error) ALWAYS closes cleanly without ever silently dropping
    /// ownership or masquerading as a human permission approval:
    /// 1. Persists `task.error` + failed checkpoint (never creates a fake human approval).
    /// 2. Wakes parent task (`parent_task_id`) with explicit 3-tier recovery instructions (backup provider -> role fallback -> self-execute).
    /// 3. Returns execution ownership to creator (`return_ownership_to_creator(..., "failed", ...)`).
    /// 4. Notifies `holder` and `creator_id` (and sends `comm` when top-level Implicit fails back to Explicit/CEO).
    pub(crate) fn escalate_terminal_task_failure(
        self: &Arc<Self>,
        task_id: &str,
        snap: &ha_types::TaskSnapshot,
        holder: &str,
        provider_label: &str,
        key_id: &str,
        model: &str,
        code: &str,
        err_summary: &str,
        turn_file_changes: &[FileChangeRecord],
        tried_providers: &std::collections::HashSet<String>,
        request_context: Option<Value>,
    ) {
        let now_utc = chrono::Utc::now();
        let sample_path = ha_operators::error_sample_op::save_error_sample(
            &self.config.data_root,
            ha_operators::error_sample_op::ErrorSampleRecord {
                sample_id: format!(
                    "err-{}-{}",
                    now_utc.timestamp_millis(),
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                ),
                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ts_ms: now_utc.timestamp_millis(),
                phase: "execution.terminal".into(),
                code: code.to_string(),
                message: err_summary.to_string(),
                retryable: false,
                provider_id: provider_label.to_string(),
                key_id: key_id.to_string(),
                model: model.to_string(),
                task_id: Some(task_id.to_string()),
                agent_key: Some(holder.to_string()),
                project_id: Some(ha_types::project_id_from_agent_key(holder).to_string()),
                tried_providers: tried_providers.iter().cloned().collect(),
                request_context,
                raw_response_tail: Vec::new(),
            },
        );
        let mut m = BTreeMap::new();
        m.insert("code".into(), Value::String(code.to_string()));
        m.insert("message".into(), Value::String(err_summary.to_string()));
        m.insert("providerId".into(), Value::String(provider_label.to_string()));
        m.insert("model".into(), Value::String(model.to_string()));
        m.insert("retryable".into(), Value::Bool(false));
        if let Some(ref sp) = sample_path {
            m.insert("errorSamplePath".into(), Value::String(sp.clone()));
        }
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.error", m);
        self.record_task_error_backoff(task_id);

        let parent_is_live = snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| self.get_task(pid))
            .map(|p| !p.snapshot.archived && p.snapshot.stage != Some(ha_types::TaskStage::Closed))
            .unwrap_or(false);
        let esc_plan = ha_operators::fsm::evaluate_terminal_escalation(
            &ha_operators::fsm::TerminalEscalationInput {
                task_id,
                holder,
                dispatch_purpose: snap.dispatch_purpose.as_ref().map(|dp| dp.kind),
                parent_task_id: snap.parent_task_id.as_deref(),
                parent_is_live,
                err_summary,
            },
        );

        match commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: "failed".into(),
                summary: err_summary.to_string(),
                turn_count: snap.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: err_summary.to_string(),
                    purpose: Some(snap.title.clone()),
                    process: Some(esc_plan.checkpoint_process_note.into()),
                    result: Some(err_summary.to_string()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: turn_file_changes.to_vec(),
                }),
                recovery_state: None,
            },
        ) {
            Ok(failed_ckpt) => self.record_error_checkpoint_slot(
                holder,
                task_id,
                &failed_ckpt.checkpoint_id,
                &failed_ckpt.title,
            ),
            Err(err) => self.report_checkpoint_failure(task_id, &err),
        }

        // Memory Agent is strictly independent and background-only: when its provider fails,
        // NEVER hand off to CEO/Explicit, NEVER mark Blocked, and NEVER raise a human approval.
        // Record the failure for deferred retry / recovery and close the failed run cleanly.
        if esc_plan.mode == ha_operators::fsm::TerminalEscalationMode::DeferMemoryClose {
            let mut deferred = BTreeMap::new();
            deferred.insert("taskId".into(), Value::String(task_id.to_string()));
            deferred.insert("title".into(), Value::String(snap.title.clone()));
            deferred.insert("agentKey".into(), Value::String(holder.to_string()));
            if let Some(ref pid) = snap.project_id {
                deferred.insert("projectId".into(), Value::String(pid.clone()));
            }
            deferred.insert("providerId".into(), Value::String(provider_label.to_string()));
            deferred.insert("model".into(), Value::String(model.to_string()));
            deferred.insert("code".into(), Value::String(code.to_string()));
            deferred.insert("message".into(), Value::String(err_summary.to_string()));
            if let Some(ref sp) = sample_path {
                deferred.insert("errorSamplePath".into(), Value::String(sp.clone()));
            }
            let deferred_path = self
                .config
                .data_root
                .join("memory")
                .join("deferred-failures.jsonl");
            let _ = self.store.append(&deferred_path, "memory.provider_failed", deferred);

            let mut cm = BTreeMap::new();
            cm.insert("closedBy".into(), Value::String("framework-memory-auditor".into()));
            cm.insert("outcome".into(), Value::String("failed".into()));
            cm.insert("deferredRetry".into(), Value::Bool(true));
            cm.insert("reason".into(), Value::String(err_summary.to_string()));
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.closed", cm);
            self.record_dispatch_event(
                task_id,
                snap.parent_task_id.as_deref(),
                snap.ticket_id.as_deref(),
                holder,
                snap.creator_id.as_deref(),
                snap.subagent_role,
                snap.task_kind,
                "task.failed",
                "failed",
                None,
                Some(err_summary),
            );
            return;
        }

        // If no live parent owns recovery, report terminal provider errors to the cluster's
        // Active CEO (`global:ceo`). A live parent receives the durable error and chooses whether
        // to escalate further; do not start a parallel CEO recovery task for the same failure.
        if esc_plan.report_to_active_ceo {
            let report = crate::cluster::ProviderErrorReport {
                source_node_id: self.local_node_id(),
                task_id: task_id.to_string(),
                task_title: snap.title.clone(),
                project_id: snap.project_id.clone(),
                agent_key: holder.to_string(),
                provider_id: provider_label.to_string(),
                model: model.to_string(),
                code: code.to_string(),
                message: err_summary.to_string(),
                tried_providers: tried_providers.iter().cloned().collect(),
                ticket_id: snap.ticket_id.clone(),
                error_sample_path: sample_path.clone(),
            };
            self.report_provider_error_to_active_ceo(report);
        }

        if esc_plan.wake_live_parent {
            if let (Some(ref parent_tid), Some(escalate_msg)) = (
                &snap.parent_task_id,
                esc_plan.parent_escalation_message,
            ) {
                let mut pinp = BTreeMap::new();
                pinp.insert("childTaskId".into(), Value::String(task_id.to_string()));
                pinp.insert("text".into(), Value::String(escalate_msg));
                if let Some(ref sp) = sample_path {
                    pinp.insert("errorSamplePath".into(), Value::String(sp.clone()));
                }
                let _ = self
                    .store
                    .append(&self.store.journal_path(parent_tid), "provider.escalation", pinp);
                if let Some(rebuilt_p) = self.store.rebuild_task_snapshot(parent_tid) {
                    self.write_state().tasks.insert(parent_tid.clone(), rebuilt_p);
                }
                let parent_active = {
                    let mut st = self.write_state();
                    if st.active.contains(parent_tid) {
                        st.pending_requeue.insert(parent_tid.clone());
                        true
                    } else {
                        false
                    }
                };
                if !parent_active {
                    let _ = self.enqueue(parent_tid);
                }
            }
        }

        // Provider failures stay strictly in error logs (`~/.humanagent/logs/errors/`),
        // control-plane `task.error`, and dispatch log — NEVER appended to chat history.
        self.record_dispatch_event(
            task_id,
            snap.parent_task_id.as_deref(),
            snap.ticket_id.as_deref(),
            holder,
            snap.creator_id.as_deref(),
            snap.subagent_role,
            snap.task_kind,
            "task.failed",
            "failed",
            None,
            Some(err_summary),
        );
        self.return_failed_turn(task_id, holder, err_summary);
    }

}

#[cfg(test)]
mod provider_router_table_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn fallback_probe_policy_table_drives_ceo_vs_non_ceo_and_rejects_conflicts() {
        let ceo = resolve_fallback_probe_policy("ceo").expect("ceo policy");
        assert_eq!(ceo.max_probes, 16);
        assert_eq!(
            ceo.on_resolve_error,
            FallbackResolutionErrorAction::SkipCandidateAndContinue
        );

        let worker = resolve_fallback_probe_policy("worker").expect("worker policy");
        assert_eq!(worker.max_probes, 1);
        assert_eq!(
            worker.on_resolve_error,
            FallbackResolutionErrorAction::ReturnError
        );

        // Mutating a table row directly changes runtime policy
        let mut mutated = FALLBACK_PROBE_POLICY_TABLE.to_vec();
        mutated[1].max_probes = 4;
        mutated[1].on_resolve_error = FallbackResolutionErrorAction::SkipCandidateAndContinue;
        let updated_worker =
            resolve_fallback_probe_policy_with_rules(&mutated, "worker").expect("mutated worker");
        assert_eq!(updated_worker.max_probes, 4);
        assert_eq!(
            updated_worker.on_resolve_error,
            FallbackResolutionErrorAction::SkipCandidateAndContinue
        );

        // Conflicting rows return explicit TABLE_RULE_AMBIGUOUS, distinct from TABLE_NO_MATCH
        let mut conflicting = FALLBACK_PROBE_POLICY_TABLE.to_vec();
        conflicting.push(FallbackProbePolicyRule {
            is_ceo: true,
            max_probes: 2,
            on_resolve_error: FallbackResolutionErrorAction::ReturnError,
        });
        assert_eq!(
            resolve_fallback_probe_policy_with_rules(&conflicting, "ceo"),
            Err("TABLE_RULE_AMBIGUOUS")
        );
        assert_eq!(
            resolve_fallback_probe_policy_with_rules(&[], "ceo"),
            Err("TABLE_NO_MATCH")
        );
    }

    #[tokio::test]
    async fn provider_pool_config_exposes_authoritative_first_response_timeout_default() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-config-timeout-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let view = rt.get_provider_pool_config();
        assert_eq!(
            view["defaultFirstResponseTimeoutMs"].as_u64(),
            Some(ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS)
        );
        assert_eq!(view["defaultFirstResponseTimeoutMs"].as_u64(), Some(60_000));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
