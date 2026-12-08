use super::*;
use ha_types::{CompressedCheckpoint, FileChangeRecord, ModelEndpointConfig, ProviderProtocol};
use ha_operators::codex_oauth_op::CODEX_DEFAULT_BASE_URL;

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
                if self.config.default_endpoint.protocol == ha_types::ProviderProtocol::Anthropic {
                    "rcc-anthropic".to_string()
                } else {
                    "rcc-responses".to_string()
                }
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
        let role_key = Self::role_routing_key_for_task(snap);
        let max_probes = if role_key == "ceo" { 16 } else { 1 };
        for _ in 0..max_probes {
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
                Err(_) if role_key == "ceo" => {
                    tried_providers.insert(fb_provider);
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Resolves the next healthy backup (fallback) endpoint from the ordered multi-level chain.
    pub async fn resolve_fallback_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
        failed_provider_id: &str,
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        let exclude = if failed_provider_id.trim().is_empty() {
            Vec::new()
        } else {
            vec![failed_provider_id.to_string()]
        };
        self.resolve_next_healthy_fallback_endpoint(snap, &exclude)
            .await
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
        let (candidate_entry, chosen_model) = {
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
            (found, model)
        };

        let entry_opt = match candidate_entry {
            Some(e) if self.is_provider_auth_and_probe_routable(&e.id) => Some((e, chosen_model)),
            _ => self.resolve_first_routable_default_provider().map(|e| {
                let m = e
                    .model
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| e.models.first().cloned());
                (e, m)
            }),
        };

        if let Some((entry, model_opt)) = entry_opt {
            if entry.kind == "http" {
                let protocol = match entry.protocol.as_deref() {
                    Some("anthropic") => ProviderProtocol::Anthropic,
                    Some("responses") => ProviderProtocol::Responses,
                    _ => self.config.default_endpoint.protocol,
                };
                let base_url = entry
                    .base_url
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self.config.default_endpoint.base_url.clone());
                if base_url.trim().is_empty() && self.config.provider_mode != "fake" {
                    return Err(format!(
                        "全局默认 Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                        entry.id
                    ));
                }
                let model = model_opt
                    .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                    .or_else(|| entry.models.first().cloned())
                    .unwrap_or_else(|| self.config.default_endpoint.model.clone());
                let key_id = ha_operators::stats_op::redact_key_identifier(
                    &entry.kind,
                    entry.api_key.as_deref(),
                    None,
                );
                return Ok((
                    ModelEndpointConfig {
                        protocol,
                        base_url,
                        api_key: entry.api_key,
                        model,
                        timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                        extra_headers: entry.headers,
                        reasoning_effort: ha_operators::provider_routing_op::normalize_thinking_effort(
                            entry.effort.as_deref(),
                        )
                        .filter(|e| *e != "off")
                        .map(ToString::to_string),
                    },
                    entry.id,
                    key_id,
                ));
            }
            if entry.kind == "codex-oauth" {
                if let Ok(token) = self.get_fresh_codex_oauth_token(&entry.id).await {
                    if let Some(account_id) = token.account_id.clone() {
                        let mut extra_headers = entry.headers.clone();
                        extra_headers.insert("chatgpt-account-id".to_string(), account_id.clone());
                        let model = model_opt
                            .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                            .or_else(|| entry.models.first().cloned())
                            .unwrap_or_else(|| "gpt-5.4".to_string());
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
                        return Ok((
                            ModelEndpointConfig {
                                protocol: ProviderProtocol::CodexResponses,
                                base_url,
                                api_key: Some(token.access_token),
                                model,
                                timeout_ms: entry
                                    .timeout_ms
                                    .or(self.config.default_endpoint.timeout_ms),
                                extra_headers,
                                reasoning_effort: ha_operators::provider_routing_op::normalize_thinking_effort(
                                    entry.effort.as_deref(),
                                )
                                .filter(|e| *e != "off")
                                .map(ToString::to_string),
                            },
                            entry.id,
                            key_id,
                        ));
                    }
                }
            }
        }

        if self.config.provider_mode == "fake" || !self.config.default_endpoint.base_url.trim().is_empty() {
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

    /// Single authoritative live endpoint resolver returning `(ModelEndpointConfig, provider_id, redacted_key_id)`.
    pub async fn resolve_live_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        let ep = self.resolve_live_endpoint_for_task(snap).await?;
        let role_key = Self::role_routing_key_for_task(snap);
        let (provider_id, kind) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let role_cfg = ha_operators::provider_routing_op::resolve_role_default_config(
                role_key,
                &st.subagent_defaults,
            );
            // Framework-Forced Role Binding: for subagent roles (planner / reviewer / worker),
            // configured role provider takes precedence over ad-hoc task providerId.
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let snap_provider = snap
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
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
            })
            .map(ha_config::canonical_provider_id)
            .unwrap_or_else(|| {
                if ep.protocol == ProviderProtocol::Anthropic {
                    "rcc-anthropic"
                } else if ep.protocol == ProviderProtocol::CodexResponses {
                    "codex-oauth"
                } else {
                    "rcc-responses"
                }
            });
            let k = st
                .provider_pool
                .get(effective_pid)
                .map(|e| e.kind.clone())
                .unwrap_or_else(|| {
                    if ep.protocol == ProviderProtocol::CodexResponses {
                        "codex-oauth".to_string()
                    } else {
                        "http".to_string()
                    }
                });
            (effective_pid.to_string(), k)
        };
        let acct = ep.extra_headers.get("chatgpt-account-id").map(String::as_str);
        let key_id = ha_operators::stats_op::redact_key_identifier(
            &kind,
            ep.api_key.as_deref(),
            acct,
        );
        Ok((ep, provider_id, key_id))
    }

    /// Single authoritative live endpoint resolver for any task turn.
    /// Reads live `provider_pool` + `subagent_defaults` + `default_provider_id`/`default_model_id`, and resolves Codex OAuth tokens on demand.
    pub async fn resolve_live_endpoint_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<ModelEndpointConfig, String> {
        let role_key = Self::role_routing_key_for_task(snap);

        let (entry_opt, chosen_model, role_cfg_cloned) = {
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
            (found, resolved_model, role_cfg.cloned())
        };

        let Some(mut entry) = entry_opt else {
            if let Some(routable_default) = self.resolve_first_routable_default_provider() {
                let mut alt_snap = snap.clone();
                alt_snap.subagent_role = None;
                alt_snap.provider_id = Some(routable_default.id);
                alt_snap.model_override = None;
                return Box::pin(self.resolve_live_endpoint_for_task(&alt_snap)).await;
            }
            if self.config.provider_mode != "fake"
                && self.config.default_endpoint.base_url.trim().is_empty()
            {
                return Err("未配置全局默认 Provider（或当前配置未通过 Probe 检测），请在系统设置中配置全局默认 Provider 并完成 Probe 验证。".to_string());
            }
            return Ok(snap
                .provider_id
                .as_deref()
                .and_then(|pid| {
                    self.config
                        .providers
                        .get(pid)
                        .or_else(|| self.config.providers.get(ha_config::canonical_provider_id(pid)))
                })
                .cloned()
                .unwrap_or_else(|| self.config.default_endpoint.clone()));
        };

        let mut chosen_model = chosen_model;
        if !self.is_provider_auth_and_probe_routable(&entry.id) {
            if let Some(routable_default) = self.resolve_first_routable_default_provider() {
                if routable_default.id != entry.id {
                    entry = routable_default;
                    chosen_model = entry
                        .model
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| entry.models.first().cloned());
                }
            }
        }

        if !entry.enabled {
            return Err(format!("Provider '{}' 已被停用，请在系统设置中启用或切换默认 Provider。", entry.id));
        }

        let effective_effort =
            ha_operators::provider_routing_op::resolve_effective_thinking_effort(
                role_key,
                role_cfg_cloned.as_ref(),
                &entry,
            );

        if entry.kind == "codex-oauth" {
            let token = self.get_fresh_codex_oauth_token(&entry.id).await?;
            let account_id = token.account_id.clone().ok_or_else(|| {
                format!(
                    "Codex OAuth provider '{}' 的令牌缺少 chatgpt_account_id，请重新授权。",
                    entry.id
                )
            })?;
            let mut extra_headers = entry.headers.clone();
            extra_headers.insert("chatgpt-account-id".to_string(), account_id);
            let model = chosen_model
                .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                .or_else(|| entry.models.first().cloned())
                .unwrap_or_else(|| "gpt-5.4".to_string());
            let base_url = entry
                .base_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.to_string());
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::CodexResponses,
                base_url,
                api_key: Some(token.access_token),
                model,
                timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                extra_headers,
                reasoning_effort: effective_effort,
            });
        }

        if entry.kind == "agy" {
            let model = chosen_model
                .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                .or_else(|| entry.models.first().cloned())
                .ok_or_else(|| format!("AGY provider '{}' 未配置模型，请先拉取 `agy models` 并选择模型", entry.id))?;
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
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url,
                api_key: None,
                model,
                timeout_ms: entry.timeout_ms,
                extra_headers: BTreeMap::new(),
                reasoning_effort: agy_eff.map(ToString::to_string),
            });
        }

        let protocol = match entry.protocol.as_deref() {
            Some("anthropic") => ProviderProtocol::Anthropic,
            Some("codex-responses") => ProviderProtocol::CodexResponses,
            Some("responses") => ProviderProtocol::Responses,
            _ => self.config.default_endpoint.protocol,
        };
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
        let model = chosen_model
            .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
            .or_else(|| entry.models.first().cloned())
            .unwrap_or_else(|| self.config.default_endpoint.model.clone());
        Ok(ModelEndpointConfig {
            protocol,
            base_url,
            api_key: entry.api_key.clone(),
            model,
            timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
            extra_headers: entry.headers.clone(),
            reasoning_effort: effective_effort,
        })
    }

    /// Resolves a live ModelEndpointConfig for an explicit `(provider_id, model, effort)` triple
    /// without role-override interception. Used by Multi-Model Design Mode participants.
    pub async fn resolve_live_endpoint_for_provider_model(
        &self,
        provider_id: &str,
        model: &str,
        effort: Option<&str>,
    ) -> Result<ModelEndpointConfig, String> {
        let pid_trimmed = provider_id.trim();
        let model_trimmed = model.trim();
        if self.config.provider_mode == "fake" {
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url: "fake://design".to_string(),
                api_key: None,
                model: if model_trimmed.is_empty() {
                    "fake-model".to_string()
                } else {
                    model_trimmed.to_string()
                },
                timeout_ms: Some(30_000),
                extra_headers: BTreeMap::new(),
                reasoning_effort: effort.map(ToString::to_string),
            });
        }
        let entry = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.provider_pool
                .get(pid_trimmed)
                .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid_trimmed)))
                .cloned()
        }
        .ok_or_else(|| format!("未找到 Provider '{}'", pid_trimmed))?;

        if !entry.enabled {
            return Err(format!("Provider '{}' 已被停用。", entry.id));
        }

        let effective_effort = effort
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| entry.effort.clone());

        if entry.kind == "codex-oauth" {
            let token = self.get_fresh_codex_oauth_token(&entry.id).await?;
            let account_id = token.account_id.clone().ok_or_else(|| {
                format!(
                    "Codex OAuth provider '{}' 的令牌缺少 chatgpt_account_id，请重新授权。",
                    entry.id
                )
            })?;
            let mut extra_headers = entry.headers.clone();
            extra_headers.insert("chatgpt-account-id".to_string(), account_id);
            let resolved_model = if !model_trimmed.is_empty() {
                model_trimmed.to_string()
            } else {
                entry
                    .model
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| entry.models.first().cloned())
                    .unwrap_or_else(|| "gpt-5.4".to_string())
            };
            let base_url = entry
                .base_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.to_string());
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::CodexResponses,
                base_url,
                api_key: Some(token.access_token),
                model: resolved_model,
                timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                extra_headers,
                reasoning_effort: effective_effort,
            });
        }

        if entry.kind == "agy" {
            let resolved_model = if !model_trimmed.is_empty() {
                model_trimmed.to_string()
            } else {
                entry
                    .model
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| entry.models.first().cloned())
                    .ok_or_else(|| format!("AGY provider '{}' 未配置模型", entry.id))?
            };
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
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url,
                api_key: None,
                model: resolved_model,
                timeout_ms: entry.timeout_ms,
                extra_headers: BTreeMap::new(),
                reasoning_effort: agy_eff.map(ToString::to_string),
            });
        }

        let protocol = match entry.protocol.as_deref() {
            Some("anthropic") => ProviderProtocol::Anthropic,
            Some("codex-responses") => ProviderProtocol::CodexResponses,
            Some("responses") => ProviderProtocol::Responses,
            _ => self.config.default_endpoint.protocol,
        };
        let base_url = entry
            .base_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.config.default_endpoint.base_url.clone());
        if base_url.trim().is_empty() {
            return Err(format!("Provider '{}' 未配置有效 baseUrl。", entry.id));
        }
        let resolved_model = if !model_trimmed.is_empty() {
            model_trimmed.to_string()
        } else {
            entry
                .model
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| entry.models.first().cloned())
                .unwrap_or_else(|| self.config.default_endpoint.model.clone())
        };
        Ok(ModelEndpointConfig {
            protocol,
            base_url,
            api_key: entry.api_key.clone(),
            model: resolved_model,
            timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
            extra_headers: entry.headers.clone(),
            reasoning_effort: effective_effort,
        })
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

        let is_memory_agent = ha_types::ConsoleAgentRole::from_agent_key(holder)
            == ha_types::ConsoleAgentRole::Memory
            || snap.creator_id.as_deref() == Some("framework-memory-auditor");

        if let Ok(failed_ckpt) = commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: "failed".into(),
                summary: err_summary.to_string(),
                turn_count: snap.turn_count + 1,
                compressed: Some(CompressedCheckpoint {
                    summary: err_summary.to_string(),
                    purpose: Some(snap.title.clone()),
                    process: Some(if is_memory_agent {
                        "记忆 Provider 不可用，已记录错误并放弃本轮（等待恢复或下次触发再执行）".into()
                    } else {
                        "主/备 Provider 均失败，已按闭合错误链终止并上报派发方".into()
                    }),
                    result: Some(err_summary.to_string()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: turn_file_changes.to_vec(),
                }),
                recovery_state: None,
            },
        ) {
            self.record_error_checkpoint_slot(
                holder,
                task_id,
                &failed_ckpt.checkpoint_id,
                &failed_ckpt.title,
            );
        }

        // Memory Agent is strictly independent and background-only: when its provider fails,
        // NEVER hand off to CEO/Explicit, NEVER mark Blocked, and NEVER raise a human approval.
        // Record the failure for deferred retry / recovery and close the failed run cleanly.
        if is_memory_agent {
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

        // Report ALL terminal provider errors to the cluster's Active CEO (`global:ceo`)
        // so CEO can diagnose and remediate (never bounce onto the same broken local/remote node
        // or synthesize a fake human permission approval).
        if snap.creator_id.as_deref() != Some("framework-provider-monitor") {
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

        if let Some(ref parent_tid) = snap.parent_task_id {
            let parent_live = self
                .get_task(parent_tid)
                .map(|p| !p.snapshot.archived && p.snapshot.stage != Some(ha_types::TaskStage::Closed))
                .unwrap_or(false);
            if parent_live {
                let role_hint = match snap.subagent_role {
                    Some(ha_types::SubagentRole::Planner) => "Planner",
                    Some(ha_types::SubagentRole::Reviewer) => "Reviewer",
                    Some(ha_types::SubagentRole::Worker) => "Worker",
                    Some(ha_types::SubagentRole::Auditor) => "Auditor",
                    None => "子任务",
                };
                let escalate_msg = format!(
                    "[Provider 失败闭合上报 · {role_hint} 子任务 {task_id}]\n{err_summary}\n\n\
                     主/备 Provider 均未能完成该请求（框架已同步上报全局 CEO，严禁将此错误作为人类审批上报）。请立即按三级兜底处理：\n\
                     1) 关闭该失败子任务（task.close）；\n\
                     2) 指定其他健康 providerId 重派，或若 {role_hint} 角色不可用则降级改派 Worker（规划/审查时设 writeScope=[]）替代；\n\
                     3) 若子角色均不可用，由你直接接管完成，或等待全局 CEO 修复 Provider 后恢复。"
                );
                let mut pinp = BTreeMap::new();
                pinp.insert("childTaskId".into(), Value::String(task_id.to_string()));
                pinp.insert("role".into(), Value::String(role_hint.to_string()));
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
        let _ = self.return_ownership_to_creator(task_id, snap, holder, "failed", None, err_summary);
    }

}
