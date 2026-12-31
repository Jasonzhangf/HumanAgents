use std::sync::Arc;
use super::*;
use ha_types::{CompressedCheckpoint, FileChangeRecord};
use ha_operators::subjects::s10_provider_routing::fallback_provider_meta_for_protocol;
use pipeline_runtime::operators::parse_gate;

impl KernelRuntime {
    pub fn get_provider_pool_config(&self) -> Value {
        let mut projects_vec: Vec<Value> = self
            .read_workspaces()
            .workspaces
            .workspaces
            .iter()
            .flat_map(|w| {
                let single = w.projects.len() == 1 && !w.name.trim().is_empty();
                let wname = w.name.trim().to_string();
                w.projects.iter().map(move |p| {
                    let display = if single || p.name.trim().is_empty() || p.name.trim() == "新项目" {
                        wname.clone()
                    } else {
                        p.name.trim().to_string()
                    };
                    (p.id.clone(), display)
                })
            })
            .filter(|(pid, _)| !ha_types::is_global_project(pid))
            .map(|(id, name)| json!({ "id": id, "name": name }))
            .collect();
        let st = self.read_provider();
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
                    "maxTokens": e.max_tokens,
                    "sendPromptCacheKey": e.send_prompt_cache_key,
                    "maxInFlight": st
                        .provider_max_inflight
                        .get(&e.id)
                        .or_else(|| {
                            st.provider_max_inflight
                                .get(ha_config::canonical_provider_id(&e.id))
                        })
                        .copied(),
                    "promptCacheRetention": e.prompt_cache_retention,
                    "anthropicCacheTtl": e.anthropic_cache_ttl,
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
        projects_vec.sort_by(|a, b| {
            let na = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let nb = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            na.to_ascii_lowercase().cmp(&nb.to_ascii_lowercase())
        });
        json!({
            "ok": true,
            "configPath": self.config.data_root.join("config.toml").display().to_string(),
            "defaultProvider": default_provider,
            "defaultModel": default_model,
            "defaultFallbackProvider": st.default_fallback_provider_id,
            "defaultFallbackModel": st.default_fallback_model_id,
            "defaultFirstResponseTimeoutMs": ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            "hasLocalCodexAuth": codex_oauth::has_local_codex_auth_file(),
            "pool": pool,
            "subagentDefaults": st.subagent_defaults,
            "projectOverrides": st.project_provider_overrides,
            "imageGeneration": {
                "outputDir": st.image_generation.output_dir,
                "effectiveOutputDir": self.effective_image_output_dir_from_cfg(&st.image_generation),
                "autoDeliverToMobile": st.image_generation.auto_deliver_to_mobile,
                "defaultSize": st.image_generation.default_size,
                "defaultQuality": st.image_generation.default_quality,
                "providerProtocols": st.image_generation.provider_protocols,
            },
            "projects": projects_vec,
        })
    }

    pub(crate) fn resolve_project_provider_override_in_state<'a>(
        &self,
        ws_st: &crate::WorkspaceRegistryState,
        st: &'a ProviderRouterState,
        project_id: Option<&str>,
    ) -> Option<&'a ha_config::ProjectProviderOverrideConfig> {
        let pid = parse_gate::first_non_empty(&[project_id.as_deref()])?;
        if ha_types::is_global_project(pid) {
            return None;
        }
        if let Some(ov) = st.project_provider_overrides.get(pid) {
            return Some(ov);
        }
        let canon = ha_types::canonical_project_id(pid);
        if canon != pid {
            if let Some(ov) = st.project_provider_overrides.get(canon) {
                return Some(ov);
            }
        }
        let ws_and_proj_names = ws_st
            .workspaces
            .workspaces
            .iter()
            .find_map(|w| {
                w.projects
                    .iter()
                    .find(|p| p.id == pid || ha_types::canonical_project_id(&p.id) == canon)
                    .map(|p| (w.name.as_str(), p.name.as_str()))
            });
        for (k, ov) in &st.project_provider_overrides {
            if k.eq_ignore_ascii_case(pid) || k.eq_ignore_ascii_case(canon) {
                return Some(ov);
            }
            if let Some((wname, pname)) = ws_and_proj_names {
                if k.eq_ignore_ascii_case(pname.trim()) || k.eq_ignore_ascii_case(wname.trim()) {
                    return Some(ov);
                }
            }
        }
        None
    }

    pub(crate) fn effective_provider_routing_for_project_in_state(
        &self,
        ws_st: &crate::WorkspaceRegistryState,
        st: &ProviderRouterState,
        project_id: Option<&str>,
    ) -> ha_operators::provider_routing_op::EffectiveProjectProviderRouting {
        let project_override =
            self.resolve_project_provider_override_in_state(ws_st, st, project_id);
        let mut eff = ha_operators::provider_routing_op::merge_project_provider_routing(
            st.default_provider_id.as_deref(),
            st.default_model_id.as_deref(),
            st.default_fallback_provider_id.as_deref(),
            st.default_fallback_model_id.as_deref(),
            &st.subagent_defaults,
            project_override,
        );
        let tmw_cfg = synthesize_tech_master_worker_role_config(
            &eff,
            project_override,
            &st.subagent_defaults,
        );
        if !tmw_cfg.is_empty() {
            eff.subagent_defaults
                .insert("tech_master_worker".to_string(), tmw_cfg);
        }
        eff
    }

    /// Single publication path for the provider pool configuration view:
    /// builds the fresh projection and broadcasts `providers.updated` once.
    pub(crate) fn publish_provider_pool_config(&self) -> Value {
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        view
    }

    /// Same as `publish_provider_pool_config`, for mutations that change effective
    /// routing and must invalidate in-flight routing delegation via epoch bump.
    pub(crate) fn publish_provider_pool_config_after_routing_change(&self) -> Value {
        self.bump_provider_routing_epoch();
        self.publish_provider_pool_config()
    }

    pub fn upsert_provider_pool_entry(
        &self,
        entry: ha_config::ProviderPoolEntry,
    ) -> Result<Value, KernelError> {
        let saved = ha_config::upsert_provider_in_config_toml(&self.config.data_root, &entry)
            .map_err(KernelError::Invalid)?;
        {
            let mut st = self.write_provider();
            st.provider_pool.insert(saved.id.clone(), saved);
        }
        Ok(self.publish_provider_pool_config_after_routing_change())
    }

    pub fn set_provider_max_inflight(
        &self,
        provider_id: &str,
        max_in_flight: Option<usize>,
    ) -> Result<Value, KernelError> {
        let canon = ha_config::canonical_provider_id(provider_id).to_string();
        ha_config::upsert_provider_max_inflight_in_config_toml(
            &self.config.data_root,
            provider_id,
            max_in_flight,
        )
        .map_err(KernelError::Invalid)?;
        {
            let mut st = self.write_provider();
            match max_in_flight {
                Some(cap) => {
                    st.provider_max_inflight.insert(canon.clone(), cap);
                    st.provider_max_inflight.insert(provider_id.trim().to_string(), cap);
                }
                None => {
                    st.provider_max_inflight.remove(&canon);
                    st.provider_max_inflight.remove(provider_id.trim());
                }
            }
        }
        self.provider_gate_notify.notify_waiters();
        Ok(self.publish_provider_pool_config())
    }

    pub fn delete_provider_pool_entry(&self, provider_id: &str) -> Result<Value, KernelError> {
        let _ignored =
            ha_config::delete_provider_from_config_toml(&self.config.data_root, provider_id)
                .map_err(KernelError::Invalid)?;
        {
            let mut st = self.write_provider();
            st.provider_pool.remove(provider_id.trim());
            if st.default_provider_id.as_deref() == Some(provider_id.trim()) {
                st.default_provider_id = None;
            }
            if st.default_fallback_provider_id.as_deref() == Some(provider_id.trim()) {
                st.default_fallback_provider_id = None;
                st.default_fallback_model_id = None;
            }
        }
        Ok(self.publish_provider_pool_config_after_routing_change())
    }

    pub fn update_provider_defaults(
        &self,
        default_provider: Option<String>,
        default_model: Option<String>,
        default_fallback_provider: Option<String>,
        default_fallback_model: Option<String>,
        subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<Value, KernelError> {
        ha_config::update_provider_defaults_in_config_toml(
            &self.config.data_root,
            default_provider.as_deref(),
            default_model.as_deref(),
            default_fallback_provider.as_deref(),
            default_fallback_model.as_deref(),
            &subagent_defaults,
        )
        .map_err(KernelError::Invalid)?;
        {
            let mut st = self.write_provider();
            if let Some(dp) = default_provider {
                let t = dp.trim();
                st.default_provider_id = if t.is_empty() { None } else { Some(t.to_string()) };
            }
            if let Some(dm) = default_model {
                let t = dm.trim();
                st.default_model_id = if t.is_empty() { None } else { Some(t.to_string()) };
            }
            if let Some(dfp) = default_fallback_provider {
                let t = dfp.trim();
                if t.is_empty() {
                    st.default_fallback_provider_id = None;
                    st.default_fallback_model_id = None;
                } else {
                    st.default_fallback_provider_id = Some(t.to_string());
                }
            }
            if let Some(dfm) = default_fallback_model {
                let t = dfm.trim();
                st.default_fallback_model_id = if t.is_empty() { None } else { Some(t.to_string()) };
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
        Ok(self.publish_provider_pool_config_after_routing_change())
    }

    pub fn update_ceo_provider_override(
        &self,
        default_provider: Option<String>,
        default_model: Option<String>,
        ceo_slot_patch: Option<&ha_config::SubagentDefaultConfig>,
    ) -> Result<Value, KernelError> {
        let next_ceo = {
            let st = self.read_provider();
            let existing = st.subagent_defaults.get("ceo");
            let mut cfg = if default_provider.is_some() || default_model.is_some() {
                let global_def_prov = st
                    .default_provider_id
                    .as_deref()
                    .map(ha_config::canonical_provider_id);
                let global_def_model = st.default_model_id.as_deref();
                ha_operators::provider_routing_op::build_ceo_session_override_config(
                    existing,
                    global_def_prov,
                    global_def_model,
                    default_provider.as_deref(),
                    default_model.as_deref(),
                )
            } else {
                existing.cloned().unwrap_or_default()
            };
            if let Some(patch) = ceo_slot_patch {
                if let Some(raw_eff) = patch.effort.as_deref() {
                    let trimmed = raw_eff.trim();
                    cfg.effort = if trimmed.is_empty() {
                        None
                    } else {
                        ha_operators::provider_routing_op::normalize_thinking_effort(Some(trimmed))
                            .map(ToString::to_string)
                    };
                }
                if let Some(raw_strategy) = patch.failover_strategy.as_deref() {
                    let trimmed = raw_strategy.trim();
                    cfg.failover_strategy = (!trimmed.is_empty()).then(|| trimmed.to_string());
                }
                if let Some(raw_fb_prov) = patch.fallback_provider.as_deref() {
                    let trimmed = raw_fb_prov.trim();
                    cfg.fallback_provider = (!trimmed.is_empty()).then(|| trimmed.to_string());
                }
                if let Some(raw_fb_model) = patch.fallback_model.as_deref() {
                    let trimmed = raw_fb_model.trim();
                    cfg.fallback_model = (!trimmed.is_empty()).then(|| trimmed.to_string());
                }
            }
            cfg
        };
        let mut ceo_only = BTreeMap::new();
        ceo_only.insert("ceo".to_string(), next_ceo.clone());
        ha_config::update_provider_defaults_in_config_toml(
            &self.config.data_root,
            None,
            None,
            None,
            None,
            &ceo_only,
        )
        .map_err(KernelError::Invalid)?;
        {
            let mut st = self.write_provider();
            if next_ceo.is_empty() {
                st.subagent_defaults.remove("ceo");
            } else {
                st.subagent_defaults.insert("ceo".to_string(), next_ceo);
            }
        }
        Ok(self.publish_provider_pool_config_after_routing_change())
    }

    pub fn sync_open_session_tasks_to_routing(
        self: &Arc<Self>,
        agent_key: &str,
    ) -> Result<usize, KernelError> {
        self.sync_open_tasks_to_live_routing(LiveRoutingSyncScope::AgentKey(agent_key))
    }

    pub fn sync_open_tasks_to_live_routing(
        self: &Arc<Self>,
        scope: LiveRoutingSyncScope<'_>,
    ) -> Result<usize, KernelError> {
        let target_ids: Vec<(String, bool)> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && !t.provider_override_pinned
                        && task_matches_live_routing_scope(&st.tasks, t, scope)
                })
                .map(|t| {
                    (
                        t.task_id.clone(),
                        t.provider_id.is_some() || t.model_override.is_some(),
                    )
                })
                .collect()
        };
        let mut updated_count = 0usize;
        for (tid, had_stale_override) in target_ids {
            if had_stale_override {
                let mut data = BTreeMap::new();
                data.insert("providerId".into(), Value::String(String::new()));
                data.insert("modelOverride".into(), Value::String(String::new()));
                data.insert("reason".into(), Value::String("跟随会话路由覆盖更新".into()));
                data.insert("switchedBy".into(), Value::String("session:routing_sync".into()));
                data.insert("overrideSource".into(), Value::String("session_routing_sync".into()));
                self.store
                    .append(&self.store.journal_path(&tid), "task.model_switched", data)?;
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                    self.write_scheduler()
                        .tasks
                        .insert(tid.clone(), Arc::new(rebuilt.clone()));
                    self.emit_task_model_switched(
                        &tid,
                        json!({
                            "providerId": rebuilt.provider_id,
                            "modelOverride": rebuilt.model_override,
                            "reason": "跟随会话路由覆盖更新",
                        }),
                    );
                }
            }
            let latest_snap = self.read_scheduler().tasks.get(&tid).cloned();
            if let Some(snap) = latest_snap {
                if let Ok(admitted) = admit_provider_select(
                    self,
                    ha_types::ProviderSelectMode::TaskTurn,
                    (Some(&snap), None),
                    (None, None),
                    (false, true, false),
                ) {
                    if let Some(model) = admitted
                        .selected_model()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.refresh_task_live_endpoint_for_routing(
                            &tid,
                            admitted.selected_provider_id(),
                            model,
                        );
                        self.emit_task_model_switched(
                            &tid,
                            json!({
                                "providerId": admitted.selected_provider_id(),
                                "modelOverride": model,
                                "model": model,
                                "reason": "live_routing_epoch_switch",
                            }),
                        );
                    }
                }
            }
            updated_count += 1;
        }
        self.bump_provider_routing_epoch();
        self.bump_tasks_version();
        Ok(updated_count)
    }

    pub fn update_project_provider_overrides(
        &self,
        project_id: &str,
        default_provider: Option<String>,
        default_model: Option<String>,
        default_fallback_provider: Option<String>,
        default_fallback_model: Option<String>,
        default_failover_strategy: Option<String>,
        subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
        clear: bool,
    ) -> Result<Value, KernelError> {
        let clean_pid = ha_config::sanitize_project_config_key(project_id).map_err(KernelError::Invalid)?;
        let canon = ha_types::canonical_project_id(&clean_pid).to_string();
        let alias_keys: Vec<String> = {
            let ws_and_proj_names = self
                .read_workspaces()
                .workspaces
                .workspaces
                .iter()
                .find_map(|w| {
                    w.projects
                        .iter()
                        .find(|p| p.id == clean_pid || ha_types::canonical_project_id(&p.id) == canon)
                        .map(|p| (w.name.clone(), p.name.clone()))
                });
            let st = self.read_provider();
            st.project_provider_overrides
                .keys()
                .filter(|k| {
                    k.eq_ignore_ascii_case(&clean_pid)
                        || k.eq_ignore_ascii_case(&canon)
                        || ws_and_proj_names.as_ref().is_some_and(|(wname, pname)| {
                            k.eq_ignore_ascii_case(pname.trim())
                                || k.eq_ignore_ascii_case(wname.trim())
                        })
                })
                .cloned()
                .collect()
        };
        let norm_opt = |opt: Option<String>| {
            opt.map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let normalized_roles: BTreeMap<String, ha_config::SubagentDefaultConfig> = if clear {
            BTreeMap::new()
        } else {
            subagent_defaults
                .into_iter()
                .filter_map(|(role, cfg)| {
                    let rk = role.trim().to_string();
                    if !ha_config::SUBAGENT_ROLE_KEYS.contains(&rk.as_str()) || cfg.is_empty() {
                        None
                    } else {
                        Some((rk, cfg))
                    }
                })
                .collect()
        };
        let (global_def_prov, global_def_model, global_def_fb_prov, global_def_fb_model, global_roles) = {
            let st = self.read_provider();
            let def_prov = st
                .default_provider_id
                .as_deref()
                .map(ha_config::canonical_provider_id)
                .map(ToString::to_string)
                .or_else(|| {
                    Some(
                        fallback_provider_meta_for_protocol(self.config.default_endpoint.protocol)
                            .0
                            .to_string(),
                    )
                });
            let def_model = st
                .default_model_id
                .clone()
                .or_else(|| Some(self.config.default_endpoint.model.clone()));
            (
                def_prov,
                def_model,
                st.default_fallback_provider_id.clone(),
                st.default_fallback_model_id.clone(),
                st.subagent_defaults.clone(),
            )
        };
        let raw_override = ha_config::ProjectProviderOverrideConfig {
            default_provider: if clear { None } else { norm_opt(default_provider) },
            default_model: if clear { None } else { norm_opt(default_model) },
            default_fallback_provider: if clear { None } else { norm_opt(default_fallback_provider) },
            default_fallback_model: if clear { None } else { norm_opt(default_fallback_model) },
            default_failover_strategy: if clear { None } else { norm_opt(default_failover_strategy) },
            subagent_defaults: normalized_roles,
        };
        let raw_tmw = if clear {
            None
        } else {
            raw_override.subagent_defaults.get("tech_master_worker").cloned()
        };
        let raw_tm_has_model_override = !clear
            && raw_override.subagent_defaults.get("tech_master").is_some_and(|c| {
                c.provider.as_deref().is_some_and(|s| !s.trim().is_empty())
                    || c.model.as_deref().is_some_and(|s| !s.trim().is_empty())
            });
        let mut next_override = if clear {
            ha_config::ProjectProviderOverrideConfig::default()
        } else {
            ha_operators::provider_routing_op::prune_redundant_project_provider_override(
                global_def_prov.as_deref(),
                global_def_model.as_deref(),
                global_def_fb_prov.as_deref(),
                global_def_fb_model.as_deref(),
                &global_roles,
                raw_override,
            )
        };
        if let Some(tmw) = raw_tmw {
            let tmw_prov = norm_opt(tmw.provider.clone());
            let tmw_model = norm_opt(tmw.model.clone());
            if tmw_prov.is_some() || tmw_model.is_some() {
                let g_tmw = global_roles.get("tech_master_worker");
                let same_prov = |a: Option<&str>, b: Option<&str>| match (
                    a.map(str::trim).filter(|s| !s.is_empty()),
                    b.map(str::trim).filter(|s| !s.is_empty()),
                ) {
                    (Some(x), Some(y)) => {
                        ha_config::canonical_provider_id(x) == ha_config::canonical_provider_id(y)
                    }
                    (None, None) => true,
                    _ => false,
                };
                let matches_global_tmw = g_tmw.is_some_and(|g| {
                    same_prov(tmw_prov.as_deref(), g.provider.as_deref())
                        && tmw_model == norm_opt(g.model.clone())
                });
                if raw_tm_has_model_override || !matches_global_tmw {
                    let slot = next_override
                        .subagent_defaults
                        .entry("tech_master_worker".to_string())
                        .or_default();
                    slot.provider = tmw_prov;
                    slot.model = tmw_model;
                }
            }
        }
        let persist_arg = if clear || next_override.is_empty() {
            None
        } else {
            Some(&next_override)
        };
        for old_key in &alias_keys {
            if persist_arg.is_none() || old_key != &clean_pid {
                ha_config::update_project_provider_overrides_in_config_toml(
                    &self.config.data_root,
                    old_key,
                    None,
                )
                .map_err(KernelError::Invalid)?;
            }
        }
        ha_config::update_project_provider_overrides_in_config_toml(
            &self.config.data_root,
            &clean_pid,
            persist_arg,
        )
        .map_err(KernelError::Invalid)?;

        {
            let mut st = self.write_provider();
            for old_key in &alias_keys {
                st.project_provider_overrides.remove(old_key);
            }
            if persist_arg.is_none() {
                st.project_provider_overrides.remove(&clean_pid);
            } else {
                st.project_provider_overrides.insert(clean_pid, next_override);
            }
        }
        Ok(self.publish_provider_pool_config_after_routing_change())
    }

    pub fn effective_image_output_dir(&self) -> PathBuf {
        let cfg = self
            .read_provider()
            .image_generation
            .clone();
        self.effective_image_output_dir_from_cfg(&cfg)
    }

    pub fn effective_image_output_dir_from_cfg(&self, cfg: &ha_config::ImageGenerationConfig) -> PathBuf {
        if let Some(dir) = cfg.output_dir.as_ref() {
            let s = dir.to_string_lossy();
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                if let Some(rest) = trimmed.strip_prefix("~/") {
                    if let Some(home) = ha_types::home_dir() {
                        return home.join(rest);
                    }
                } else if trimmed == "~" {
                    if let Some(home) = ha_types::home_dir() {
                        return home;
                    }
                }
                return PathBuf::from(trimmed);
            }
        }
        self.config.effective_image_output_dir()
    }

    pub fn update_image_generation_config(
        &self,
        cfg: ha_config::ImageGenerationConfig,
    ) -> Result<Value, KernelError> {
        ha_config::update_image_generation_config_in_config_toml(&self.config.data_root, &cfg)
            .map_err(KernelError::Invalid)?;
        {
            let mut st = self.write_provider();
            st.image_generation = cfg;
        }
        Ok(self.publish_provider_pool_config())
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
        (task_id, snap, holder): (&str, &ha_types::TaskSnapshot, &str),
        (provider_label, key_id, model): (&str, &str, &str),
        (code, err_summary): (&str, &str),
        (turn_file_changes, tried_providers): (
            &[FileChangeRecord],
            &std::collections::HashSet<String>,
        ),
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
        let recovery_class =
            ha_operators::fsm::error_fsm_op::classify_error_recovery_class(code, err_summary, false);
        if matches!(
            recovery_class,
            ha_types::ErrorRecoveryClass::RecoverableInfra
                | ha_types::ErrorRecoveryClass::RecoverableWithProviderSwitch
        ) || ha_operators::fsm::is_provider_error(code, err_summary)
        {
            let proj_for_sig = snap
                .project_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| ha_types::project_id_from_agent_key(holder));
            let sig = format!("{provider_label}:{code}");
            self.record_project_infra_failure_signature(
                proj_for_sig,
                &sig,
                now_utc.timestamp_millis(),
            );
        }
        let mut m = BTreeMap::new();
        m.insert("code".into(), Value::String(code.to_string()));
        m.insert("message".into(), Value::String(err_summary.to_string()));
        m.insert("providerId".into(), Value::String(provider_label.to_string()));
        m.insert("model".into(), Value::String(model.to_string()));
        m.insert("retryable".into(), Value::Bool(false));
        if let Ok(rc_val) = serde_json::to_value(recovery_class) {
            m.insert("recoveryClass".into(), rc_val);
        }
        if let Some(ref sp) = sample_path {
            m.insert("errorSamplePath".into(), Value::String(sp.clone()));
        }
        if let Err(err) = self
            .store
            .append(&self.store.journal_path(task_id), "task.error", m)
        {
            eprintln!(
                "[ha-runtime][provider] failed to append task.error for {task_id}: {err}"
            );
        }
        self.broadcast_update(
            "task.error",
            json!({
                "taskId": task_id,
                "code": code,
                "message": err_summary,
                "providerId": provider_label,
                "model": model,
                "recoveryClass": recovery_class,
                "retryable": false,
            }),
        );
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
            Ok(_failed_ckpt) => {}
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
            if let Err(err) =
                self.store
                    .append(&deferred_path, "memory.provider_failed", deferred)
            {
                eprintln!(
                    "[ha-runtime][provider] failed to append memory.provider_failed to {} for {task_id}: {err}",
                    deferred_path.display()
                );
            }

            let mut cm = BTreeMap::new();
            cm.insert("closedBy".into(), Value::String("framework-memory-auditor".into()));
            cm.insert("outcome".into(), Value::String("failed".into()));
            cm.insert("deferredRetry".into(), Value::Bool(true));
            cm.insert("reason".into(), Value::String(err_summary.to_string()));
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(task_id), "task.closed", cm)
            {
                eprintln!(
                    "[ha-runtime][provider] failed to append task.closed for deferred memory failure {task_id}: {err}"
                );
            }
            self.record_dispatch_event(
                ha_operators::subjects::s5_terminal_review_plan::DispatchLogEventSpec {
                    task_id,
                    parent_task_id: snap.parent_task_id.as_deref(),
                    ticket_id: snap.ticket_id.as_deref(),
                    actor_agent_key: holder,
                    target_agent_key: snap.creator_id.as_deref(),
                    subagent_role: snap.subagent_role,
                    task_kind: snap.task_kind,
                    action: "task.failed",
                    status: "failed",
                    summary: Some(err_summary),
                    ..Default::default()
                },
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
                if let Err(err) = self
                    .store
                    .append(&self.store.journal_path(parent_tid), "provider.escalation", pinp)
                {
                    eprintln!(
                        "[ha-runtime][provider] failed to append provider.escalation to parent {parent_tid} from {task_id}: {err}"
                    );
                }
                if let Some(rebuilt_p) = self.store.rebuild_task_snapshot(parent_tid) {
                    self.write_scheduler().tasks.insert(parent_tid.clone(), Arc::new(rebuilt_p));
                }
                let parent_active = {
                    let mut st = self.write_scheduler();
                    if st.active.contains(parent_tid) {
                        st.pending_requeue.insert(parent_tid.clone());
                        true
                    } else {
                        false
                    }
                };
                if !parent_active {
                    if let Err(err) = self.enqueue(parent_tid) {
                        eprintln!(
                            "[ha-runtime][provider] failed to enqueue parent {parent_tid} after provider escalation from {task_id}: {err}"
                        );
                    }
                }
            }
        }

        self.record_dispatch_event(
            ha_operators::subjects::s5_terminal_review_plan::DispatchLogEventSpec {
                task_id,
                parent_task_id: snap.parent_task_id.as_deref(),
                ticket_id: snap.ticket_id.as_deref(),
                actor_agent_key: holder,
                target_agent_key: snap.creator_id.as_deref(),
                subagent_role: snap.subagent_role,
                task_kind: snap.task_kind,
                action: "task.failed",
                status: "failed",
                summary: Some(err_summary),
                ..Default::default()
            },
        );
        self.return_failed_turn(task_id, holder, err_summary);
        // Surface terminal provider/network failures directly to user-facing top-level sessions
        // using conclusion-chat dedupe so `finalize_turn` never double-posts the same failure.
        if ha_types::is_user_facing_agent_key(holder) && snap.parent_task_id.is_none() {
            let notice = ha_operators::fsm::error_fsm_op::format_user_facing_failure_notice(
                &snap.title,
                err_summary,
                Some(code),
                Some(provider_label),
                Some(model),
                recovery_class,
            );
            let auth_snap = self
                .store
                .rebuild_task_snapshot(task_id)
                .unwrap_or_else(|| snap.clone());
            let summary_short: String = err_summary.chars().take(160).collect();
            let meta = self.build_task_conclusion_meta(&auth_snap, "failed", Some(&summary_short));
            self.append_task_conclusion_chat_with_meta(&notice, holder, task_id, Some(&meta));
        }
    }

}



mod s10_provider_routing_impl {
//! S10 Provider Routing runtime Subject (`S10_PROVIDER_ROUTING`, layer `L0Base`).
//!
//! Pure provider/model/protocol selection (`S10_PROVIDER_SELECT`) and failover/probe
//! adjudication (`S10_PROVIDER_FAILOVER`) execute through `ha_operators::subjects::s10_provider_routing`.
//! Async OAuth token refresh, endpoint materialization, and probe execution remain in
//! `provider_router.rs` and `provider_health.rs`.

use crate::cluster::now_epoch_ms;
use crate::KernelRuntime;
use std::sync::Arc;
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
use pipeline_runtime::operators::parse_gate;

fn resolve_scope_project_id<'a>(
    task: Option<&'a TaskSnapshot>,
    agent_key: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(pid) = task
        .and_then(|t| t.project_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(pid);
    }
    if let Some(ak) = agent_key
        .map(str::trim)
        .filter(|s| s.contains(':'))
    {
        let pid = ha_types::project_id_from_agent_key(ak);
        if !pid.trim().is_empty() {
            return Some(pid);
        }
    }
    if let Some(ak) = task
        .and_then(|t| t.agent_key.as_deref())
        .map(str::trim)
        .filter(|s| s.contains(':'))
    {
        let pid = ha_types::project_id_from_agent_key(ak);
        if !pid.trim().is_empty() {
            return Some(pid);
        }
    }
    None
}

fn build_routing_context(
    rt: &KernelRuntime,
    project_id: Option<&str>,
    task_role_key: Option<String>,
) -> ProviderRoutingContext {
    let now = now_epoch_ms();
    let (default_provider_id, default_model_id, effective_global_fallbacks, role_defaults, mut pool) = {
        let ws_st = rt.read_workspaces();
        let st = rt.read_provider();
        let eff = rt.effective_provider_routing_for_project_in_state(&ws_st, &st, project_id);
        drop(ws_st);
        let eff_global_fb_disabled = eff
            .default_failover_strategy
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("disabled") || s.eq_ignore_ascii_case("none"));
        let effective_global_fallbacks: Vec<String> = if eff_global_fb_disabled {
            Vec::new()
        } else if let Some(ref p) = eff.default_fallback_provider {
            let entry = match eff.default_fallback_model.as_deref() {
                Some(m) if !m.trim().is_empty() => format!("{p}/{}", m.trim()),
                _ => p.clone(),
            };
            vec![entry]
        } else {
            rt.config.global_fallback_providers.clone()
        };
        let role_defaults: Vec<RoleRoutingSpec> = eff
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
        let pool: Vec<ProviderCandidateSpec> = st
            .provider_pool
            .values()
            .map(|entry| {
                let canon = canonical_provider_id(&entry.id);
                let health_opt = st
                    .provider_health
                    .get(canon)
                    .or_else(|| st.provider_health.get(&entry.id));
                let (circuit_routable, consecutive_failures, circuit_open, last_error) =
                    match health_opt {
                        Some(h) => {
                            let routable = is_provider_routable(h, now);
                            let open =
                                matches!(effective_circuit_state(h, now), Ok(CircuitState::Open));
                            (routable, h.consecutive_failures, open, h.last_error.clone())
                        }
                        None => (true, 0, false, None),
                    };
                ProviderCandidateSpec {
                    id: entry.id.clone(),
                    kind: entry.kind.clone(),
                    enabled: entry.enabled,
                    protocol: entry.protocol.clone(),
                    base_url: entry.base_url.clone(),
                    model: entry.model.clone(),
                    models: entry.models.clone(),
                    effort: entry.effort.clone(),
                    prompt_mode: entry.prompt_mode.clone(),
                    has_api_key: entry
                        .api_key
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                    oauth_authorized: true,
                    circuit_routable,
                    consecutive_failures,
                    circuit_open,
                    last_error,
                }
            })
            .collect();
        (
            eff.default_provider,
            eff.default_model,
            effective_global_fallbacks,
            role_defaults,
            pool,
        )
    };

    for spec in &mut pool {
        if resolve_provider_transport_mode(&spec.kind) == ProviderTransportMode::CodexOauth {
            spec.oauth_authorized = rt.load_codex_oauth_token(&spec.id).is_some();
        }
    }

    ProviderRoutingContext {
        static_provider_ids: rt.config.providers.keys().cloned().collect(),
        global_fallback_providers: effective_global_fallbacks,
        role_defaults,
        pool,
        task_role_key,
        default_provider_id,
        default_model_id,
        default_endpoint: Some(rt.config.default_endpoint.clone()),
        provider_mode: rt.config.provider_mode.clone(),
    }
}

/// Adjudicates one provider/model/protocol selection request through `S10_PROVIDER_SELECT`.
pub fn admit_provider_select(
    rt: &KernelRuntime,
    mode: ProviderSelectMode,
    (task, agent_key): (Option<&TaskSnapshot>, Option<&str>),
    (explicit_provider_id, explicit_model_override): (Option<&str>, Option<&str>),
    (allow_default_fallback, require_enabled, require_auth_and_circuit): (bool, bool, bool),
) -> Result<AdmittedProviderSelect, String> {
    admit_provider_select_for_mode(
        rt,
        mode,
        (task, agent_key, None),
        (explicit_provider_id, explicit_model_override),
        (allow_default_fallback, require_enabled, require_auth_and_circuit),
    )
}

/// Scope for immediate live routing synchronization across open unpinned tasks & workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveRoutingSyncScope<'a> {
    Project(&'a str),
    Ceo,
    Global,
    AgentKey(&'a str),
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn slot_has_model_override(slot: &ha_config::SubagentDefaultConfig) -> bool {
    slot.provider.as_deref().is_some_and(|s| !s.trim().is_empty())
        || slot.model.as_deref().is_some_and(|s| !s.trim().is_empty())
}

fn task_is_tech_master_root(snap: &TaskSnapshot) -> bool {
    snap.is_tech_master_mode()
        || snap.policy_subagent_role() == Some(ha_types::SubagentRole::TechMaster)
        || snap
            .agent_key
            .as_deref()
            .is_some_and(|ak| ha_types::ConsoleAgentRole::from_agent_key(ak) == ha_types::ConsoleAgentRole::TechMaster)
}

pub(crate) fn is_task_under_tech_master_lineage_in_map(
    tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
    snap: &TaskSnapshot,
) -> bool {
    let mut parent_id = snap
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if parent_id.is_none() {
        return false;
    }
    let mut visited = std::collections::HashSet::new();
    for _ in 0..16 {
        let Some(pid) = parent_id else {
            break;
        };
        if !visited.insert(pid) {
            break;
        }
        let Some(anc) = tasks.get(pid) else {
            return snap.creator_id.as_deref().is_some_and(|c| {
                ha_types::ConsoleAgentRole::from_agent_key(c)
                    == ha_types::ConsoleAgentRole::TechMaster
            });
        };
        if task_is_tech_master_root(anc) {
            return true;
        }
        parent_id = anc
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
    }
    false
}

fn task_matches_project_id(t: &TaskSnapshot, target_pid: &str, target_canon: &str) -> bool {
    if let Some(pid) = t.project_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if pid.eq_ignore_ascii_case(target_pid)
            || ha_types::canonical_project_id(pid).eq_ignore_ascii_case(target_canon)
        {
            return true;
        }
    }
    if let Some(ak) = t.agent_key.as_deref().map(str::trim).filter(|s| s.contains(':')) {
        let pid = ha_types::project_id_from_agent_key(ak);
        if pid.eq_ignore_ascii_case(target_pid)
            || ha_types::canonical_project_id(pid).eq_ignore_ascii_case(target_canon)
        {
            return true;
        }
    }
    false
}

pub(super) fn task_matches_live_routing_scope(
    tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
    t: &TaskSnapshot,
    scope: LiveRoutingSyncScope<'_>,
) -> bool {
    match scope {
        LiveRoutingSyncScope::Global => true,
        LiveRoutingSyncScope::Project(raw_pid) => {
            let pid = raw_pid.trim();
            if pid.is_empty() {
                return false;
            }
            let canon = ha_types::canonical_project_id(pid);
            if task_matches_project_id(t, pid, canon) {
                return true;
            }
            let mut cur = t.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let mut visited = std::collections::HashSet::new();
            for _ in 0..16 {
                let Some(parent_id) = cur else { break };
                if !visited.insert(parent_id) {
                    break;
                }
                let Some(anc) = tasks.get(parent_id) else { break };
                if task_matches_project_id(anc, pid, canon) {
                    return true;
                }
                cur = anc.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            }
            false
        }
        LiveRoutingSyncScope::Ceo => {
            if t.agent_key
                .as_deref()
                .is_some_and(|ak| ak.eq_ignore_ascii_case("global:ceo"))
            {
                return true;
            }
            let mut cur = t.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let mut visited = std::collections::HashSet::new();
            for _ in 0..16 {
                let Some(parent_id) = cur else { break };
                if !visited.insert(parent_id) {
                    break;
                }
                let Some(anc) = tasks.get(parent_id) else { break };
                if anc
                    .agent_key
                    .as_deref()
                    .is_some_and(|ak| ak.eq_ignore_ascii_case("global:ceo"))
                {
                    return true;
                }
                cur = anc.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            }
            false
        }
        LiveRoutingSyncScope::AgentKey(raw_ak) => {
            let ak = raw_ak.trim();
            if ak.is_empty() {
                return false;
            }
            if ak.eq_ignore_ascii_case("global:ceo") {
                return task_matches_live_routing_scope(tasks, t, LiveRoutingSyncScope::Ceo);
            }
            if ak.contains(':') {
                let pid = ha_types::project_id_from_agent_key(ak);
                if !pid.trim().is_empty() {
                    return task_matches_live_routing_scope(
                        tasks,
                        t,
                        LiveRoutingSyncScope::Project(pid),
                    );
                }
            }
            if t.agent_key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(ak)) {
                return true;
            }
            let mut cur = t.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let mut visited = std::collections::HashSet::new();
            for _ in 0..16 {
                let Some(parent_id) = cur else { break };
                if !visited.insert(parent_id) {
                    break;
                }
                let Some(anc) = tasks.get(parent_id) else { break };
                if anc.agent_key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(ak)) {
                    return true;
                }
                cur = anc.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            }
            false
        }
    }
}

/// Synthesizes the effective `tech_master_worker` role config with bundled follow-manager semantics:
/// 1. Project fixed `tech_master_worker` (`provider`/`model`)
/// 2. Project `tech_master` override -> worker follows project TechMaster
/// 3. Global fixed `tech_master_worker` (`provider`/`model`)
/// 4. Bundled follow effective `tech_master` (or global default)
pub(crate) fn synthesize_tech_master_worker_role_config(
    eff: &ha_operators::provider_routing_op::EffectiveProjectProviderRouting,
    project_override: Option<&ha_config::ProjectProviderOverrideConfig>,
    global_roles: &BTreeMap<String, ha_config::SubagentDefaultConfig>,
) -> ha_config::SubagentDefaultConfig {
    let proj_tmw = project_override.and_then(|ov| ov.subagent_defaults.get("tech_master_worker"));
    let proj_tm = project_override.and_then(|ov| ov.subagent_defaults.get("tech_master"));
    let global_tmw = global_roles.get("tech_master_worker");
    let eff_tm = eff.subagent_defaults.get("tech_master");

    let eff_tm_prov = eff_tm
        .and_then(|c| non_empty_trimmed(c.provider.as_deref()))
        .or_else(|| non_empty_trimmed(eff.default_provider.as_deref()));
    let eff_tm_model = eff_tm
        .and_then(|c| non_empty_trimmed(c.model.as_deref()))
        .or_else(|| non_empty_trimmed(eff.default_model.as_deref()));

    let proj_tmw_fixed = proj_tmw.is_some_and(slot_has_model_override);
    let proj_tm_override = proj_tm.is_some_and(slot_has_model_override);
    let global_tmw_fixed = global_tmw.is_some_and(slot_has_model_override);

    let (provider, model) = if proj_tmw_fixed {
        let p_tmw = proj_tmw.expect("checked some");
        let prov = non_empty_trimmed(p_tmw.provider.as_deref());
        let model = non_empty_trimmed(p_tmw.model.as_deref());
        if prov.is_some() {
            (prov, model)
        } else {
            (eff_tm_prov.clone(), model)
        }
    } else if proj_tm_override {
        (eff_tm_prov.clone(), eff_tm_model.clone())
    } else if global_tmw_fixed {
        let g_tmw = global_tmw.expect("checked some");
        let prov = non_empty_trimmed(g_tmw.provider.as_deref());
        let model = non_empty_trimmed(g_tmw.model.as_deref());
        if prov.is_some() {
            (prov, model)
        } else {
            (eff_tm_prov.clone(), model)
        }
    } else {
        (eff_tm_prov.clone(), eff_tm_model.clone())
    };

    let effort = proj_tmw
        .and_then(|c| non_empty_trimmed(c.effort.as_deref()))
        .or_else(|| global_tmw.and_then(|c| non_empty_trimmed(c.effort.as_deref())))
        .or_else(|| {
            eff.subagent_defaults
                .get("worker")
                .and_then(|w| non_empty_trimmed(w.effort.as_deref()))
        })
        .or_else(|| Some("medium".to_string()));

    let has_fb = |c: &ha_config::SubagentDefaultConfig| {
        non_empty_trimmed(c.fallback_provider.as_deref()).is_some()
            || !c.fallback_providers.is_empty()
            || non_empty_trimmed(c.failover_strategy.as_deref()).is_some()
    };
    let fb_src = if proj_tmw.is_some_and(has_fb) {
        proj_tmw
    } else if !proj_tm_override && global_tmw.is_some_and(has_fb) {
        global_tmw
    } else {
        eff_tm
    };
    let (fallback_provider, fallback_model, fallback_providers, failover_strategy) = match fb_src {
        Some(c) => (
            non_empty_trimmed(c.fallback_provider.as_deref()),
            non_empty_trimmed(c.fallback_model.as_deref()),
            c.fallback_providers
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            non_empty_trimmed(c.failover_strategy.as_deref()),
        ),
        None => (None, None, Vec::new(), None),
    };

    ha_config::SubagentDefaultConfig {
        provider,
        model,
        effort,
        fallback_provider,
        fallback_model,
        fallback_providers,
        failover_strategy,
    }
}

fn resolve_effective_task_role_key(rt: &KernelRuntime, snap: &TaskSnapshot) -> String {
    let base = role_routing_key_for_task(snap);
    if ha_operators::runtime_wire_op::is_tech_master_lineage_overridable_role_key(base)
        && is_task_under_tech_master_lineage_in_map(&rt.read_scheduler().tasks, snap)
    {
        "tech_master_worker".to_string()
    } else {
        base.to_string()
    }
}

pub fn admit_provider_select_for_mode(
    rt: &KernelRuntime,
    mode: ProviderSelectMode,
    (task, agent_key, interactive_mode): (
        Option<&TaskSnapshot>,
        Option<&str>,
        Option<ha_types::InteractiveMode>,
    ),
    (explicit_provider_id, explicit_model_override): (Option<&str>, Option<&str>),
    (allow_default_fallback, require_enabled, require_auth_and_circuit): (bool, bool, bool),
) -> Result<AdmittedProviderSelect, String> {
    let task_role_key = task
        .map(|snap| resolve_effective_task_role_key(rt, snap))
        .or_else(|| {
            (interactive_mode == Some(ha_types::InteractiveMode::TechMaster))
                .then(|| "tech_master".to_string())
        });
    let mode_agent_key = (mode == ProviderSelectMode::Intake
        && interactive_mode == Some(ha_types::InteractiveMode::TechMaster))
    .then(|| {
        let proj = agent_key
            .map(ha_types::project_id_from_agent_key)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        format!("{proj}:tech_master")
    });
    let effective_agent_key = mode_agent_key.as_deref().or(agent_key);
    let project_id = resolve_scope_project_id(task, effective_agent_key);
    let ctx = build_routing_context(rt, project_id, task_role_key);
    let (provider_id, model_override) = match mode {
        ProviderSelectMode::TaskTurn => (
            task.and_then(|t| t.provider_id.as_deref()),
            task.and_then(|t| t.model_override.as_deref()),
        ),
        _ => (explicit_provider_id, explicit_model_override),
    };
    let req = ProviderSelectRequest {
        mode,
        is_subagent: task.is_some_and(|t| t.subagent_role.is_some()),
        provider_id,
        model_override,
        agent_key: effective_agent_key,
        allow_default_fallback,
        require_enabled,
        require_auth_and_circuit,
    };
    let res = s10_provider_select().run(&ctx, req);
    res
}

fn admit_provider_failover(
    rt: &KernelRuntime,
    mode: ProviderFailoverMode,
    task: Option<&TaskSnapshot>,
    agent_key: Option<&str>,
    exclude_providers: &[String],
) -> Result<AdmittedProviderFailover, String> {
    let task_role_key = task.map(|snap| resolve_effective_task_role_key(rt, snap));
    let project_id = resolve_scope_project_id(task, agent_key);
    let ctx = build_routing_context(rt, project_id, task_role_key);
    let req = ProviderFailoverRequest {
        mode,
        design_member_blocked: task.is_some_and(|t| t.is_design_member()),
        agent_key,
        exclude_providers,
    };
    s10_provider_failover().run(&ctx, req)
}

fn lookup_pool_entry_in_runtime(
    rt: &KernelRuntime,
    provider_id: &str,
) -> Option<ProviderPoolEntry> {
    let st = rt.read_provider();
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
    match admitted.source() {
        ProviderSelectionSource::PoolEntry => {
            let entry = lookup_pool_entry_in_runtime(rt, admitted.selected_provider_id())
                .ok_or_else(|| {
                    format!(
                        "provider `{}` disappeared from provider pool",
                        admitted.selected_provider_id()
                    )
                })?;
            let model = admitted
                .selected_model()
                .map(ToString::to_string)
                .ok_or_else(|| format!("provider `{}` resolved without model", entry.id))?;
            let base_url = admitted
                .resolved_base_url()
                .map(ToString::to_string)
                .unwrap_or_else(|| rt.config.default_endpoint.base_url.clone());

            match admitted.transport_mode() {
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
                            protocol: admitted.wire_protocol(),
                            base_url,
                            api_key: Some(token.access_token),
                            model,
                            timeout_ms: entry.timeout_ms.or(rt.config.default_endpoint.timeout_ms),
                            first_response_timeout_ms: entry.first_response_timeout_ms,
                            max_tokens: entry.max_tokens,
                            extra_headers,
                            reasoning_effort: admitted.effective_effort().map(ToString::to_string),
                            send_prompt_cache_key: entry.send_prompt_cache_key,
                            prompt_cache_retention: entry.prompt_cache_retention,
                            anthropic_cache_ttl: entry.anthropic_cache_ttl,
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
                            protocol: admitted.wire_protocol(),
                            base_url,
                            api_key: None,
                            model,
                            timeout_ms: entry.timeout_ms,
                            first_response_timeout_ms: entry.first_response_timeout_ms,
                            max_tokens: entry.max_tokens,
                            extra_headers: BTreeMap::new(),
                            reasoning_effort: admitted.effective_effort().map(ToString::to_string),
                            send_prompt_cache_key: None,
                            prompt_cache_retention: None,
                            anthropic_cache_ttl: None,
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
                            protocol: admitted.wire_protocol(),
                            base_url,
                            api_key: entry.api_key,
                            model,
                            timeout_ms: entry.timeout_ms.or(rt.config.default_endpoint.timeout_ms),
                            first_response_timeout_ms: entry.first_response_timeout_ms,
                            max_tokens: entry.max_tokens,
                            extra_headers: entry.headers,
                            reasoning_effort: admitted.effective_effort().map(ToString::to_string),
                            send_prompt_cache_key: entry.send_prompt_cache_key,
                            prompt_cache_retention: entry.prompt_cache_retention,
                            anthropic_cache_ttl: entry.anthropic_cache_ttl,
                        },
                        entry.id,
                        key_id,
                    ))
                }
            }
        }
        ProviderSelectionSource::StaticConfigProvider => {
            let lookup_id = admitted
                .static_config_lookup_id()
                .unwrap_or_else(|| admitted.selected_provider_id());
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
            Ok((ep, admitted.selected_provider_id().to_string(), key_id))
        }
        ProviderSelectionSource::DefaultEndpointFallback => {
            let ep = rt.config.default_endpoint.clone();
            let key_id = if admitted.mode() == ProviderSelectMode::Intake {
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
            Ok((ep, admitted.selected_provider_id().to_string(), key_id))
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
        (Some(snap), None),
        (None, None),
        (false, true, false),
    )?;
    materialize_admitted_endpoint(rt, &admitted).await
}

/// Authoritative S10 runtime Intake endpoint resolver backed by `S10_PROVIDER_SELECT`.
pub async fn resolve_live_intake_endpoint_via_chip(
    rt: &KernelRuntime,
    agent_key: &str,
) -> Result<(ModelEndpointConfig, String, String), String> {
    resolve_live_intake_endpoint_with_override_via_chip(rt, agent_key, None, None).await
}

/// Authoritative S10 runtime Intake endpoint resolver honoring optional explicit session/task overrides.
pub async fn resolve_live_intake_endpoint_with_override_via_chip(
    rt: &KernelRuntime,
    agent_key: &str,
    explicit_provider_id: Option<&str>,
    explicit_model_override: Option<&str>,
) -> Result<(ModelEndpointConfig, String, String), String> {
    resolve_live_intake_endpoint_for_mode_via_chip(
        rt,
        agent_key,
        None,
        explicit_provider_id,
        explicit_model_override,
    )
    .await
}

/// Authoritative S10 runtime Intake endpoint resolver honoring interactive mode (`TechMaster`).
pub async fn resolve_live_intake_endpoint_for_mode_via_chip(
    rt: &KernelRuntime,
    agent_key: &str,
    interactive_mode: Option<ha_types::InteractiveMode>,
    explicit_provider_id: Option<&str>,
    explicit_model_override: Option<&str>,
) -> Result<(ModelEndpointConfig, String, String), String> {
    let admitted = admit_provider_select_for_mode(
        rt,
        ProviderSelectMode::Intake,
        (None, Some(agent_key), interactive_mode),
        (explicit_provider_id, explicit_model_override),
        (true, false, false),
    )?;
    match materialize_admitted_endpoint(rt, &admitted).await {
        Ok(resolved) => Ok(resolved),
        Err(_)
            if admitted.source() == ProviderSelectionSource::PoolEntry
                && admitted.transport_mode() == ProviderTransportMode::CodexOauth
                && (rt.config.provider_mode == "fake"
                    || !rt.config.default_endpoint.base_url.trim().is_empty()) =>
        {
            let fallback_pid = rt
                .read_provider()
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
            if admitted.source() == ProviderSelectionSource::PoolEntry
                && admitted.transport_mode() == ProviderTransportMode::CodexOauth =>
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
    let project_id = resolve_scope_project_id(Some(snap), None);
    let ctx = build_routing_context(rt, project_id, task_role_key);
    let admitted = s10_provider_select().run(
        &ctx,
        ProviderSelectRequest { mode: ProviderSelectMode::TaskTurn, is_subagent: false, provider_id: Some(provider_id), model_override: model_override.as_deref(), agent_key: None, allow_default_fallback: false, require_enabled: true, require_auth_and_circuit: false, },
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
    let (_, _, design_member_blocked, _, on_resolve_error, candidates) = failover.into_parts();
    if design_member_blocked {
        return Ok(None);
    }
    for cand in candidates {
        match resolve_fallback_task_endpoint_via_chip(rt, snap, &cand.provider_id, cand.model).await {
            Ok(resolved) => return Ok(Some(resolved)),
            Err(e) => match on_resolve_error {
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
    if failover.design_member_blocked() {
        return Ok(None);
    }
    for cand in failover
        .candidates()
        .iter()
        .filter(|c| c.auth_and_probe_routable)
        .chain(
            failover
                .candidates()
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
        .candidates()
        .iter()
        .filter(|c| c.auth_and_probe_routable)
        .chain(
            failover
                .candidates()
                .iter()
                .filter(|c| !c.auth_and_probe_routable),
        )
    {
        let admitted = admit_provider_select(
            rt,
            ProviderSelectMode::ExplicitCandidate,
            (None, Some(failover.role_key())),
            (Some(&cand.provider_id), cand.model.as_deref()),
            (false, true, false),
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

/// Authoritative S10 runtime routing config validator backed by `S10_PROVIDER_SELECT`.
pub fn validate_provider_routing_via_chip(
    rt: &KernelRuntime,
    default_provider: Option<&str>,
    default_fallback_provider: Option<&str>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
) -> Result<Vec<String>, KernelError> {
    let mut target_pids: Vec<String> = Vec::new();
    let mut push_pid = |raw: Option<&str>| {
        if let Some(p) = parse_gate::first_non_empty(&[raw.as_deref()]) {
            let canon = canonical_provider_id(p).to_string();
            if !target_pids.contains(&canon) {
                target_pids.push(canon);
            }
        }
    };
    push_pid(default_provider);
    push_pid(default_fallback_provider);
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
            (None, None),
            (Some(&pid), None),
            (false, true, false),
        )
        .map_err(KernelError::Invalid)?;
        if let Some(warning) = admitted.health_warning() {
            warnings.push(warning.to_string());
        }
    }
    Ok(warnings)
}

}

pub use s10_provider_routing_impl::*;
