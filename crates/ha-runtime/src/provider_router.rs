use super::*;
use ha_types::{CompressedCheckpoint, FileChangeRecord, ModelEndpointConfig};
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

    /// Resolves the next untried backup endpoint for a task's role via `S10_PROVIDER_FAILOVER`.
    pub async fn resolve_next_fallback_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
        tried_providers: &mut std::collections::HashSet<String>,
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        crate::subjects::s10_provider_routing::resolve_next_fallback_via_chip(
            self,
            snap,
            tried_providers,
        )
        .await
    }

    /// Resolves the live provider endpoint for Two-Tier Intake (`ceo` / `explicit`) via
    /// `S10_PROVIDER_SELECT`, ensuring intake never falls back to stale `127.0.0.1:4444`
    /// or unauthenticated `codex-oauth`.
    pub async fn resolve_live_intake_endpoint_with_meta(
        &self,
        agent_key: &str,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        crate::subjects::s10_provider_routing::resolve_live_intake_endpoint_via_chip(
            self, agent_key,
        )
        .await
    }

    /// Resolves the next healthy fallback endpoint for Two-Tier Intake via `S10_PROVIDER_FAILOVER`,
    /// skipping any provider already in `exclude_providers`.
    pub async fn resolve_next_healthy_intake_fallback_endpoint(
        &self,
        agent_key: &str,
        exclude_providers: &[String],
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        crate::subjects::s10_provider_routing::resolve_next_healthy_intake_fallback_via_chip(
            self,
            agent_key,
            exclude_providers,
        )
        .await
    }

    /// Single authoritative live endpoint resolver returning `(ModelEndpointConfig, provider_id, redacted_key_id)`
    /// via `S10_PROVIDER_SELECT`.
    pub async fn resolve_live_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        crate::subjects::s10_provider_routing::resolve_live_task_endpoint_via_chip(self, snap).await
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

#[cfg(test)]
mod provider_router_table_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::subjects::s10_provider_routing::{
        resolve_fallback_probe_policy, resolve_fallback_probe_policy_with_rules,
        FallbackProbePolicyRule, FALLBACK_PROBE_POLICY_TABLE,
    };
    use ha_types::{FallbackResolutionErrorAction, ProviderProtocol};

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

    #[tokio::test]
    async fn s10_runtime_provider_select_and_failover_route_task_and_intake_endpoints() {
        let dir = std::env::temp_dir().join(format!(
            "ha-provider-s10-router-{}",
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

        let mk_entry = |id: &str, proto: &str, model: &str| ha_config::ProviderPoolEntry {
            id: id.into(),
            kind: "http".into(),
            label: Some(id.into()),
            enabled: true,
            protocol: Some(proto.into()),
            base_url: Some("http://127.0.0.1:4444".into()),
            api_key: Some("sk-test".into()),
            profile: None,
            model: Some(model.into()),
            models: vec![model.into()],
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
            st.provider_pool.insert(
                "rcc-responses".into(),
                mk_entry("rcc-responses", "responses", "gpt-5.4"),
            );
            st.provider_pool.insert(
                "rcc-anthropic".into(),
                mk_entry("rcc-anthropic", "anthropic", "claude-sonnet-4"),
            );
            st.default_provider_id = Some("rcc-responses".into());
            st.default_model_id = Some("gpt-5.4".into());
            st.subagent_defaults.insert(
                "ceo".into(),
                ha_config::SubagentDefaultConfig {
                    provider: Some("rcc-responses".into()),
                    fallback_providers: vec!["rcc-anthropic/claude-sonnet-4".into()],
                    ..Default::default()
                },
            );
        }

        let (intake_ep, intake_pid, _) = rt
            .resolve_live_intake_endpoint_with_meta("global:ceo")
            .await
            .expect("intake endpoint");
        assert_eq!(intake_pid, "rcc-responses");
        assert_eq!(intake_ep.protocol, ProviderProtocol::Responses);
        assert_eq!(intake_ep.model, "gpt-5.4");

        let (fb_ep, fb_pid, _) = rt
            .resolve_next_healthy_intake_fallback_endpoint("global:ceo", &["rcc-responses".into()])
            .await
            .expect("intake fallback")
            .expect("some intake fallback");
        assert_eq!(fb_pid, "rcc-anthropic");
        assert_eq!(fb_ep.protocol, ProviderProtocol::Anthropic);
        assert_eq!(fb_ep.model, "claude-sonnet-4");

        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-s10-rt",
            "title": "s10 rt",
            "directive": "run",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
            "agentKey": "global:ceo"
        }))
        .unwrap();
        let mut tried = std::collections::HashSet::from(["rcc-responses".to_string()]);
        let (task_fb_ep, task_fb_pid, _) = rt
            .resolve_next_fallback_endpoint_with_meta_for_task(&snap, &mut tried)
            .await
            .expect("task fallback")
            .expect("some task fallback");
        assert_eq!(task_fb_pid, "rcc-anthropic");
        assert_eq!(task_fb_ep.protocol, ProviderProtocol::Anthropic);

        snap.provider_id = Some("rcc-anthropic".into());
        let task_ep = rt.resolve_live_endpoint_for_task(&snap).await.unwrap();
        assert_eq!(task_ep.protocol, ProviderProtocol::Anthropic);
        assert_eq!(task_ep.model, "claude-sonnet-4");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
