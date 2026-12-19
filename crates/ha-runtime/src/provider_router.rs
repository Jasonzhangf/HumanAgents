use super::*;
use ha_types::{CompressedCheckpoint, FileChangeRecord};
use ha_operators::subjects::s10_provider_routing::fallback_provider_meta_for_protocol;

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
        let mut projects_vec: Vec<Value> = st
            .workspaces
            .workspaces
            .iter()
            .flat_map(|w| {
                let single = w.projects.len() == 1 && !w.name.trim().is_empty();
                let wname = w.name.trim().to_string();
                w.projects.iter().map(move |p| {
                    let display = if single {
                        wname.clone()
                    } else if p.name.trim().is_empty() || p.name.trim() == "新项目" {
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
        st: &'a RuntimeState,
        project_id: Option<&str>,
    ) -> Option<&'a ha_config::ProjectProviderOverrideConfig> {
        let pid = project_id.map(str::trim).filter(|s| !s.is_empty())?;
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
        let ws_and_proj_names = st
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
        st: &RuntimeState,
        project_id: Option<&str>,
    ) -> (
        Option<String>,
        Option<String>,
        BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) {
        let project_override = self.resolve_project_provider_override_in_state(st, project_id);
        ha_operators::provider_routing_op::merge_project_provider_routing(
            st.default_provider_id.as_deref(),
            st.default_model_id.as_deref(),
            &st.subagent_defaults,
            project_override,
        )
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

    pub fn update_project_provider_overrides(
        &self,
        project_id: &str,
        default_provider: Option<String>,
        default_model: Option<String>,
        subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
        clear: bool,
    ) -> Result<Value, KernelError> {
        let clean_pid = ha_config::sanitize_project_config_key(project_id).map_err(KernelError::Invalid)?;
        let canon = ha_types::canonical_project_id(&clean_pid).to_string();
        let alias_keys: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let ws_and_proj_names = st.workspaces.workspaces.iter().find_map(|w| {
                w.projects
                    .iter()
                    .find(|p| p.id == clean_pid || ha_types::canonical_project_id(&p.id) == canon)
                    .map(|p| (w.name.clone(), p.name.clone()))
            });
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
        let (global_def_prov, global_def_model, global_roles) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
            (def_prov, def_model, st.subagent_defaults.clone())
        };
        let raw_override = ha_config::ProjectProviderOverrideConfig {
            default_provider: if clear { None } else { norm_opt(default_provider) },
            default_model: if clear { None } else { norm_opt(default_model) },
            subagent_defaults: normalized_roles,
        };
        let next_override = if clear {
            ha_config::ProjectProviderOverrideConfig::default()
        } else {
            ha_operators::provider_routing_op::prune_redundant_project_provider_override(
                global_def_prov.as_deref(),
                global_def_model.as_deref(),
                &global_roles,
                raw_override,
            )
        };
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
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            for old_key in &alias_keys {
                st.project_provider_overrides.remove(old_key);
            }
            if persist_arg.is_none() {
                st.project_provider_overrides.remove(&clean_pid);
            } else {
                st.project_provider_overrides.insert(clean_pid, next_override);
            }
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    pub fn effective_image_output_dir(&self) -> PathBuf {
        let cfg = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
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
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.image_generation = cfg;
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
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
        if let Err(err) = self
            .store
            .append(&self.store.journal_path(task_id), "task.error", m)
        {
            eprintln!(
                "[ha-runtime][provider] failed to append task.error for {task_id}: {err}"
            );
        }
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
                if let Err(err) = self
                    .store
                    .append(&self.store.journal_path(parent_tid), "provider.escalation", pinp)
                {
                    eprintln!(
                        "[ha-runtime][provider] failed to append provider.escalation to parent {parent_tid} from {task_id}: {err}"
                    );
                }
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
                    if let Err(err) = self.enqueue(parent_tid) {
                        eprintln!(
                            "[ha-runtime][provider] failed to enqueue parent {parent_tid} after provider escalation from {task_id}: {err}"
                        );
                    }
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

