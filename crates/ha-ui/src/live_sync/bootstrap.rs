// @chip:circuit-pure
use super::*;
use ha_types::circuit_ops::{when, on_some, on_ok, mux2_lazy, mux_opt_lazy, json_escape_char};
use pipeline_runtime::operators::parse_gate;

pub fn clear_demo_seeds_for_live_mode(store: &mut UiV2AppStore) {
    store.workspaces.clear();
    store.projects.clear();
    store.global_agents.clear();
    store.hosts.clear();
    store.node_metrics.clear();
    store.provider_pool.clear();
    store.default_provider_id.clear();
    store.default_model_id.clear();
    store.default_fallback_provider.clear();
    store.default_fallback_model.clear();
    store.role_routing.clear();
    store.project_provider_overrides.clear();
    store.mcp_servers.clear();
    store.mcp_candidates.clear();
    store.selected_mcp_servers.clear();
    store.sse_store = crate::ops::SseDeltaStore::new();
    store.ceo_turns.clear();
    store.project_turns.clear();
    store.session_turns.clear();
    store.chat_oldest_seq.clear();
    store.chat_latest_seq.clear();
    store.chat_has_more.clear();
    store.chat_loading_slots.clear();
    store.chat_loaded_slots.clear();
    store.chat_error_slots.clear();
    store.sessions_by_agent.clear();
    store.session_completed_at_ms.clear();
    store.live_session_slots.clear();
    store.active_session_by_agent.clear();
    store.active_session_id = ha_types::DEFAULT_MAIN_SESSION_ID.to_string();
    store.task_details.clear();
    store.task_journal_latest_seq.clear();
    store.agent_state_hydrated_version.clear();
    store.active_intakes.clear();
    store.task_live_telemetry.clear();
    store.task_runtime_status.clear();
    store.agent_runtime_status.clear();
    store.authoritative_projection = None;
    store.authoritative_projection_version = 0;
    store.user_explicit_mode_agents.clear();
    store.provider_ui_picker_target_worker = false;
    store.pending_submission = None;
    store.tickets.clear();
    store.patrol_items.clear();
    store.scheduled_patrol_counts_by_project.clear();
    store.scheduled_timer_counts_by_project.clear();
    store.design_sessions.clear();
    store.allowed_paths.clear();
    store.agent_primary_path.clear();
    store.agent_sandbox_mode.clear();
    store.pending_images.clear();
    store.queued_prompts.clear();
    store.queued_prompt_items.clear();
    store.approval_items.clear();
    store.approval_audit_advice.clear();
    store.approval_extra_meta.clear();
    store.approval_multi_selected.clear();
    store.approval_selection.clear();
    store.turn_user_images.clear();
    store.active_center_tab = "session".to_string();
    store.checkpoints.clear();
    store.context_layers.clear();
    store.bugs.clear();
    store.bug_selection.clear();
    store.memory_candidates.clear();
    store.memory_selection.clear();
    store.stored_memories.clear();
    store.usage_kpis = None;
    store.vault_entries.clear();
    store.daemon_permissions.clear();
    store.daemon_permissions_any_needs_restart = false;
    store.safety_guard_raw_config = None;
    store.android_storage_policy = AndroidStoragePolicyState::default();
    store.sandbox_state = PRootSandboxState::default();
    store.zterm_state = ZTermRemoteState::default();
    store.vscreen_state = VScreenStatusState::default();
    store.mobile_exec = crate::store::MobileExecUiState::default();
    store.browser_state = BrowserLiveState::default();
    store.global_search_open = false;
    store.global_search_query.clear();
    store.global_search_hits.clear();
    store.global_search_loading = false;
    store.global_search_project_id = None;
    store.expanded_history_projects.clear();
    store.search_highlight_session_id = None;
    store.scope_menu_open = false;
    store.composer_plus_open = false;
    store.startup_gate_reason = None;
    store.thinking_modal_task_id = None;
    store.remote_flags.restarting_freeze = false;
    store.self_source_repo_path = None;
    store.upgrade_inbox.clear();
    store.upgrade_auto_promote_draft.clear();
    store.cordis_graph = None;

    store.active_project_id.clear();
    store.ceo_agent_key = "global:ceo".to_string();
    store.active_agent_key = "global:ceo".to_string();
    store.conn.active_url.clear();
    store.conn.profile = ConnProfileKind::Localhost;
    store.conn.account_handle = "本机守护进程".to_string();
    store.conn.connected_host_id = "local".to_string();
    store.conn.last_probe_latency_ms = None;

    store.provider_model.active_provider = "自动路由".to_string();
    store.provider_model.active_model = "加载中...".to_string();
    store.provider_model.quota_summary = "正在同步远端 Provider 池...".to_string();
    store.provider_model.context_used_tokens = 0;
    store.provider_model.context_layer_summary = "正在同步会话上下文预算...".to_string();

    store.remote_flags.active_daemon_version = "rust".to_string();
    store.remote_flags.ota_staged_version = None;
    store.remote_flags.ota_staged_release_id = None;
    store.remote_flags.lkg_backup_version = "LKG 双备份就绪".to_string();
    store.remote_flags.status_notice = None;
    store.remote_flags.status_error_notice = None;
    store.live_hydrating = true;
    store.ui_state_hydrated = false;
    store.ui_state_user_navigated = false;
    store.ui_state_url_pinned = false;
    store.ui_state_user_mutated_prefs = false;
}

pub fn parse_client_bootstrap_value(v: &Value) -> ClientBootstrap {
    let proto = v
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(CLIENT_BRIDGE_PROTOCOL_VERSION);
    let platform = v
        .get("platform")
        .and_then(Value::as_str)
        .map(ClientPlatform::parse_loose)
        .unwrap_or(ClientPlatform::Web);
    let mode = v
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("local-host-and-ui")
        .to_string();
    let active_endpoint = v
        .get("activeEndpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut capabilities = ClientCapabilities::default();
    on_some(v.get("capabilities"), |c| { let b = |k: &str, d: bool| c.get(k).and_then(Value::as_bool).unwrap_or(d);
        capabilities.remote_ui_only = b("remoteUiOnly", false);
        capabilities.can_host_local_daemon = b("canHostLocalDaemon", false);
        capabilities.supports_native_notifications = b("supportsNativeNotifications", false);
        capabilities.supports_clipboard_images = b("supportsClipboardImages", true);
        capabilities.supports_endpoint_switcher = b("supportsEndpointSwitcher", true);
        capabilities.supports_external_links = b("supportsExternalLinks", false);
        capabilities.supports_global_floating_window = b("supportsGlobalFloatingWindow", false);
        capabilities.supports_inbound_share = b("supportsInboundShare", false);
        capabilities.supports_storage_bridge = b("supportsStorageBridge", false); });
    let mut endpoints = Vec::new();
    on_some(v.get("endpoints").and_then(Value::as_array), |arr| {
        for ep in arr {
            let base_url = ep
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let Some(()) = (!base_url.is_empty()).then_some(()) else { continue; };
            let id = ep
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(base_url)
                .to_string();
            let label = ep
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or(base_url)
                .to_string();
            let is_default = ep
                .get("isDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            endpoints.push(BootstrapEndpointEntry {
                id,
                label,
                base_url: base_url.to_string(),
                is_default,
            });
        }
    });
    let app_version_name = v
        .get("appVersionName")
        .or_else(|| v.get("app_version_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    ClientBootstrap {
        protocol_version: proto,
        platform,
        mode,
        capabilities,
        active_endpoint,
        endpoints,
        app_version_name,
    }
}

pub(crate) fn push_get_effect(store: &mut UiV2AppStore, tag: &str, api_subpath: &str) {
    let tok = effective_bearer(store).map(str::to_string);
    on_ok(build_query_get_request(&store.live_base_url, tok.as_deref(), api_subpath), |request| {
        let has_existing = store.pending_http_effects.iter().any(|e| e.tag == tag);
        let mut request = Some(request);
        when(has_existing, || {
            on_some(
                store.pending_http_effects.iter_mut().find(|e| e.tag == tag),
                |existing| {
                    on_some(request.take(), |req| existing.request = req);
                },
            );
        });
        when(!has_existing, || {
            on_some(request.take(), |req| {
                store.pending_http_effects.push(HostHttpEffect {
                    tag: tag.to_string(),
                    request: req,
                });
            });
        });
    });
}

pub(crate) fn push_post_raw(
    store: &mut UiV2AppStore,
    tag: &str,
    api_path: &str,
    route_key: &str,
    body_json: String,
) {
    let tok = effective_bearer(store).map(str::to_string);
    on_ok(build_raw_post_request(
        &store.live_base_url,
        tok.as_deref(),
        api_path,
        route_key,
        body_json,
    ), |request| { store.pending_http_effects.push(HostHttpEffect {
            tag: tag.to_string(),
            request,
        }); });
}

pub(crate) fn push_put_raw(
    store: &mut UiV2AppStore,
    tag: &str,
    api_path: &str,
    route_key: &str,
    body_json: String,
) {
    let tok = effective_bearer(store).map(str::to_string);
    on_ok(build_raw_put_request(
        &store.live_base_url,
        tok.as_deref(),
        api_path,
        route_key,
        body_json,
    ), |request| {
        let has_existing = store.pending_http_effects.iter().any(|e| e.tag == tag);
        let mut request = Some(request);
        when(has_existing, || {
            on_some(
                store.pending_http_effects.iter_mut().find(|e| e.tag == tag),
                |existing| {
                    on_some(request.take(), |req| existing.request = req);
                },
            );
        });
        when(!has_existing, || {
            on_some(request.take(), |req| {
                store.pending_http_effects.push(HostHttpEffect {
                    tag: tag.to_string(),
                    request: req,
                });
            });
        });
    });
}

pub(crate) fn push_delete_raw(
    store: &mut UiV2AppStore,
    tag: &str,
    api_path: &str,
    route_key: &str,
) {
    let tok = effective_bearer(store).map(str::to_string);
    on_ok(build_raw_delete_request(&store.live_base_url, tok.as_deref(), api_path, route_key), |request| { store.pending_http_effects.push(HostHttpEffect {
            tag: tag.to_string(),
            request,
        }); });
}

pub(crate) fn active_workspace_cwd(store: &UiV2AppStore) -> Option<&str> {
    store
        .active_project()
        .map(|p| p.cwd.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let p = store.agent_primary_path.trim();
            (!p.is_empty()).then_some(p)
        })
}

pub(crate) fn active_workspace_cwd_query(store: &UiV2AppStore) -> String {
    mux_opt_lazy(
        active_workspace_cwd(store),
        |cwd| format!("?workspaceCwd={}", urlencode_component(cwd)),
        || String::new(),
    )
}

pub fn queue_mcp_hydration(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let qs = active_workspace_cwd_query(store);
    push_get_effect(store, "mcp_servers", &format!("api/mcp/servers{qs}"));
    push_get_effect(
        store,
        "mcp_candidates",
        &format!("api/mcp/external-candidates{qs}"),
    );
}

pub fn queue_skills_hydration(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let qs = active_workspace_cwd_query(store);
    push_get_effect(store, "skills", &format!("api/skills{qs}"));
}

pub fn queue_providers_if_needed(store: &mut UiV2AppStore) {
    let Some(()) = (store.live_sync_enabled && store.provider_pool.is_empty()).then_some(()) else {
        return;
    };
    push_get_effect(store, "providers_config", "api/providers");
}

pub fn queue_archived_sessions_for_project(store: &mut UiV2AppStore, project_id: &str) {
    let Some(()) = store.live_sync_enabled.then_some(()) else {
        return;
    };
    let explicit_key = store
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .map(|p| p.explicit_agent_key.clone());
    let is_self_source = store
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .is_some_and(|p| p.is_self_source);
    on_some(explicit_key, |ak| {
        let enc = urlencode_component(&ak);
        push_get_effect(
            store,
            &format!("agent_sessions:{ak}"),
            &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
        );
    });
    when(is_self_source, || {
        let tm_key = format!("{project_id}:tech_master");
        let enc = urlencode_component(&tm_key);
        push_get_effect(
            store,
            &format!("agent_sessions:{tm_key}"),
            &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
        );
    });
}

pub fn on_composer_inject_opened(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    queue_mcp_hydration(store);
}

pub fn queue_session_search(store: &mut UiV2AppStore) {
    let Some(()) = store.live_sync_enabled.then_some(()) else { return; };
    let q_enc = urlencode_component(store.global_search_query.trim());
    let state_param =
        crate::wire_tables::normalize_global_search_kind_wire(&store.global_search_kind);
    let include_body = mux2_lazy(
        store.global_search_include_body,
        || "true",
        || "false",
    );
    let pid_opt = (store.global_search_scope == "current")
        .then(|| store.effective_global_search_project_id())
        .flatten();
    let pid_qs = mux_opt_lazy(
        pid_opt,
        |pid| format!("&projectId={}", urlencode_component(pid)),
        String::new,
    );
    store.global_search_loading = true;
    push_get_effect(
        store,
        "chat_sessions_search",
        &format!(
            "api/chat/sessions/search?q={q_enc}{pid_qs}&state={state_param}&includeBody={include_body}&limit=80"
        ),
    );
}

pub fn on_mobile_exec_opened(store: &mut UiV2AppStore) {
    let Some(()) = store.live_sync_enabled.then_some(()) else { return; };
    // Android-only surfaces: desktop hosts (macOS/Web) must never probe the loopback vscreen
    // server or PRoot sandbox status.
    when(is_android_local_host_mode(&store.bootstrap), || {
        queue_vscreen_hydration(store);
        push_get_effect(store, "sandbox_status", "api/android/sandbox/status");
    });
    when(is_storage_bridge_client(&store.bootstrap), || {
        push_get_effect(store, "a11y_status", "api/android/a11y/status");
        push_get_effect(store, "android_browser_status", "api/android/browser/status");
    });
}

pub fn on_context_drawer_opened(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let selected = store.debug_context.selected_index;
    refresh_debug_context(store, selected);
}

pub fn on_debug_request_selected(store: &mut UiV2AppStore, index: usize) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    refresh_debug_context(store, Some(index));
}

fn refresh_debug_context(store: &mut UiV2AppStore, req_index: Option<usize>) {
    let ak = store.active_agent_key.clone();
    let enc = urlencode_component(ak.trim());
    let url = mux_opt_lazy(
        req_index,
        |idx| format!("api/agents/{enc}/debug-context?reqIndex={idx}"),
        || format!("api/agents/{enc}/debug-context"),
    );
    push_get_effect(store, &format!("debug_ctx:{ak}"), &url);
}

pub(crate) fn write_json_value_no_float(v: &Value, out: &mut String) {
    when(v.is_null(), || out.push_str("null"));
    when(v.is_boolean(), || {
        out.push_str(mux2_lazy(v.as_bool().unwrap_or(false), || "true", || "false"));
    });
    when(v.is_number(), || {
        let num_text = v
            .as_u64()
            .map(|u| u.to_string())
            .or_else(|| v.as_i64().map(|i| i.to_string()))
            .unwrap_or_else(|| "0".to_string());
        out.push_str(&num_text);
    });
    when(v.is_string(), || {
        on_some(v.as_str(), |s| out.push_str(&q(s)));
    });
    when(v.is_array(), || {
        on_some(v.as_array(), |arr| {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                when(i > 0, || out.push(','));
                write_json_value_no_float(item, out);
            }
            out.push(']');
        });
    });
    when(v.is_object(), || {
        on_some(v.as_object(), |map| {
            out.push('{');
            for (i, (k, val)) in map.iter().enumerate() {
                when(i > 0, || out.push(','));
                out.push_str(&q(k));
                out.push(':');
                write_json_value_no_float(val, out);
            }
            out.push('}');
        });
    });
}

pub(crate) fn serialize_safety_guard_body(store: &UiV2AppStore) -> String {
    let en = store.remote_flags.sandbox_fence_on;
    let orig_opt = store.safety_guard_raw_config.as_ref().and_then(Value::as_object);
    mux_opt_lazy(
        orig_opt,
        |orig| {
            let mut out = String::with_capacity(256);
            out.push('{');
            out.push_str("\"enabled\":");
            out.push_str(mux2_lazy(en, || "true", || "false"));
            for (k, val) in orig {
                let Some(()) = (k != "enabled").then_some(()) else { continue; };
                out.push(',');
                out.push_str(&q(k));
                out.push(':');
                when(k == "enforceWorkspaceWriteFence", || {
                    out.push_str(mux2_lazy(en, || "true", || "false"));
                });
                when(k != "enforceWorkspaceWriteFence", || {
                    write_json_value_no_float(val, &mut out);
                });
            }
            out.push('}');
            out
        },
        || format!("{{\"enabled\":{}}}", mux2_lazy(en, || "true", || "false")),
    )
}

pub(crate) fn q(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        on_some(json_escape_char(ch), |esc| out.push_str(esc));
        when(json_escape_char(ch).is_none() && ch.is_control(), || out.push(' '));
        when(json_escape_char(ch).is_none() && !ch.is_control(), || out.push(ch));
    }
    out.push('"');
    out
}

pub(crate) fn push_op_json(
    store: &mut UiV2AppStore,
    tag: &str,
    resource: &str,
    target_id: &str,
    op: &str,
    extra_fields_json: &str,
) {
    let mut body = String::with_capacity(extra_fields_json.len() + 32);
    body.push_str("{\"op\":");
    body.push_str(&q(op));
    when(!extra_fields_json.is_empty(), || { body.push(',');
        body.push_str(extra_fields_json); });
    body.push('}');
    let enc_res = urlencode_component(resource);
    let enc_id = urlencode_component(target_id);
    when(tag == "op:provider.set_defaults", || {
        store.provider_config_writes_in_flight =
            store.provider_config_writes_in_flight.saturating_add(1);
    });
    push_post_raw(
        store,
        tag,
        &format!("api/op/{enc_res}/{enc_id}"),
        &format!("{resource}.{op}"),
        body,
    );
}

pub fn enable_live_sync_and_queue_hydration(
    store: &mut UiV2AppStore,
    base_url_override: Option<&str>,
    bearer_override: Option<&str>,
    bootstrap: Option<ClientBootstrap>,
) {
    clear_demo_seeds_for_live_mode(store);
    store.live_sync_enabled = true;
    on_some(bootstrap, |boot| { store.bootstrap = boot; });
    let had_bearer_override = bearer_override.is_some();
    on_some(bearer_override.map(str::trim), |tok| {
        when(!tok.is_empty(), || { store.conn.bearer_token = tok.to_string(); });
    });
    when(!had_bearer_override, || { store.conn.bearer_token.clear(); });

    let candidate_base = base_url_override
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "local")
        .map(str::to_string)
        .or_else(|| {
            let b = store.bootstrap.active_endpoint.trim();
            (!b.is_empty()).then(|| b.to_string())
        });

    let had_candidate_base = candidate_base.is_some();
    on_some(candidate_base, |raw_ep| {
        on_ok(normalize_daemon_endpoint(&raw_ep), |norm| {
            let _profile = store.conn.set_endpoint(&norm);
            store.live_base_url = norm;
        });
    });
    when(!had_candidate_base, || { store.live_base_url.clear(); });

    store.sse_stream_url = Some(build_sse_events_url(&store.live_base_url));
    queue_full_hydration(store);
}

pub(crate) fn find_top_live_task_ids_for_session(
    store: &UiV2AppStore,
    limit: usize,
) -> Vec<String> {
    let Some(()) = (!(limit == 0)).then_some(()) else { return Vec::new(); };
    let ak = store.active_agent_key.as_str();
    let pid = store.active_project_id.as_str();
    let is_global_session =
        store.scene == crate::ops::PrimaryScene::CeoOriginHome || ak.starts_with("global:");
    let cands: Vec<&TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            !t.archived
                && t.status.is_live()
                && (t.agent_key.as_deref() == Some(ak)
                    || t.current_owner.as_deref() == Some(ak)
                    || mux2_lazy(is_global_session, || { store.task_belongs_to_active_session_lane(t) }, || { !pid.is_empty() && store.task_belongs_to_active_session_lane(t) }))
        })
        .collect();
    let (picked, _) = crate::chips::borderless_stream_chip::select_compact_live_task_cards(
        &cands,
        &store.task_runtime_status,
    );
    picked
        .into_iter()
        .take(limit)
        .map(|t| t.task_id.clone())
        .collect()
}

pub(crate) fn state_snapshot_url(store: &UiV2AppStore, active_limit: usize) -> String {
    let ver = store.sse_store.last_tasks_version();
    mux2_lazy(
        ver > 0,
        || format!("api/state/snapshot?activeLimit={active_limit}&sinceVersion={ver}"),
        || format!("api/state/snapshot?activeLimit={active_limit}"),
    )
}

pub(crate) fn live_task_journal_url(store: &UiV2AppStore, task_id: &str) -> String {
    let enc_tid = urlencode_component(task_id);
    let since = store
        .task_journal_latest_seq
        .get(task_id)
        .copied()
        .unwrap_or(0);
    mux2_lazy(
        since > 0,
        || {
            format!(
                "api/tasks/{enc_tid}?journalLimit=40&includeTrace=false&taskCompact=true&journalSinceSeq={since}"
            )
        },
        || format!("api/tasks/{enc_tid}?journalLimit=40&includeTrace=false&taskCompact=true"),
    )
}

pub(crate) fn agent_state_slim_url(store: &UiV2AppStore, agent_key: &str) -> String {
    let trimmed = agent_key.trim();
    let enc = urlencode_component(trimmed);
    let ver = store
        .agent_state_hydrated_version
        .get(trimmed)
        .copied()
        .unwrap_or(0);
    mux2_lazy(
        ver > 0,
        || {
            format!(
                "api/agents/{enc}/state?completedLimit=0&includeInbox=false&includeTickets=false&includeBoard=false&includeScope=false&sinceVersion={ver}"
            )
        },
        || {
            format!(
                "api/agents/{enc}/state?completedLimit=0&includeInbox=false&includeTickets=false&includeBoard=false&includeScope=false"
            )
        },
    )
}

pub(crate) fn queue_active_session_live_journal(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    for tid in find_top_live_task_ids_for_session(store, 4) {
        let url = live_task_journal_url(store, &tid);
        push_get_effect(store, &format!("live_journal:{tid}"), &url);
    }
}

pub(crate) fn chat_history_url(
    agent_key: &str,
    session_id: Option<&str>,
    limit: usize,
) -> String {
    let enc = urlencode_component(agent_key.trim());
    mux_opt_lazy(
        parse_gate::first_non_empty(&[session_id.as_deref()]),
        |sid| {
            let enc_sid = urlencode_component(sid);
            format!("api/chat/history?agentKey={enc}&sessionId={enc_sid}&limit={limit}&activeTasksOnly=true&taskLimit=12")
        },
        || format!("api/chat/history?agentKey={enc}&limit={limit}&activeTasksOnly=true&taskLimit=12"),
    )
}

pub(crate) fn chat_history_incremental_url(
    store: &UiV2AppStore,
    agent_key: &str,
    session_id: Option<&str>,
    limit: usize,
) -> String {
    let slot_key = ha_types::effective_session_slot_key(agent_key, session_id);
    let since = store.chat_latest_seq.get(&slot_key).copied().unwrap_or(0);
    let use_inc = since > 0 && store.chat_loaded_slots.contains(&slot_key);
    mux2_lazy(
        use_inc,
        || {
            let enc = urlencode_component(agent_key.trim());
            mux_opt_lazy(
                parse_gate::first_non_empty(&[session_id.as_deref()]),
                |sid| {
                    let enc_sid = urlencode_component(sid);
                    format!("api/chat/history?agentKey={enc}&sessionId={enc_sid}&sinceSeq={since}&limit={limit}&includeTasks=false")
                },
                || format!("api/chat/history?agentKey={enc}&sinceSeq={since}&limit={limit}&includeTasks=false"),
            )
        },
        || chat_history_url(agent_key, session_id, limit),
    )
}

pub(crate) fn trim_session_slot_to_tail(
    store: &mut UiV2AppStore,
    agent_key: &str,
    session_id: Option<&str>,
) {
    let resolved_sid = ha_types::normalize_session_id(session_id);
    let slot_key = ha_types::effective_session_slot_key(agent_key, Some(&resolved_sid));
    let mut trimmed_turns: Option<Vec<ConversationTurnEntry>> = None;
    on_some(store.session_turns.get_mut(&slot_key), |existing| {
        when(existing.len() > SESSION_INITIAL_TAIL_LIMIT, || {
            let drop_n = existing.len() - SESSION_INITIAL_TAIL_LIMIT;
            existing.drain(0..drop_n);
            trimmed_turns = Some(existing.clone());
        });
    });
    on_some(trimmed_turns, |turns| {
        on_some(turns.iter().filter_map(|t| t.seq).next(), |new_min| {
            store.chat_oldest_seq.insert(slot_key.clone(), new_min);
        });
        store.chat_has_more.insert(slot_key.clone(), true);
        when(ha_types::is_main_session_id(&resolved_sid), || {
            let is_ceo_agent = agent_key == store.ceo_agent_key || agent_key == "global:ceo";
            when(is_ceo_agent, || {
                store.ceo_turns = turns.clone();
            });
            when(!is_ceo_agent, || {
                on_some(agent_key.split_once(':'), |(proj_id, role_part)| {
                    when(role_part == "explicit", || {
                        store.project_turns.insert(proj_id.to_string(), turns.clone());
                    });
                });
            });
        });
    });
}

pub fn queue_session_hydration(store: &mut UiV2AppStore, agent_key: &str) {
    let Some(()) = (!(!store.live_sync_enabled || agent_key.trim().is_empty())).then_some(()) else { return; };
    let enc = urlencode_component(agent_key.trim());
    let sid_opt = (agent_key == store.active_agent_key && !store.active_session_id.trim().is_empty())
        .then(|| store.active_session_id.clone());
    let slot_key = ha_types::effective_session_slot_key(agent_key, sid_opt.as_deref());
    when(!store.chat_loaded_slots.contains(&slot_key), || {
        store.chat_loading_slots.insert(slot_key.clone());
    });
    store.chat_error_slots.remove(&slot_key);
    push_get_effect(
        store,
        &format!("chat:{agent_key}"),
        &chat_history_incremental_url(store, agent_key, sid_opt.as_deref(), SESSION_INITIAL_TAIL_LIMIT),
    );
    push_get_effect(
        store,
        &format!("agent_state:{agent_key}"),
        &agent_state_slim_url(store, agent_key),
    );
    when(
        store.drawer.drawer_open
            && store.drawer.drawer_kind == crate::ops::DrawerKind::ContextLayers,
        || {
            refresh_debug_context(store, None);
        },
    );
    let queue_url = mux_opt_lazy(
        sid_opt.as_deref(),
        |sid| format!("chat/queue?agentKey={enc}&sessionId={}", urlencode_component(sid)),
        || format!("chat/queue?agentKey={enc}"),
    );
    push_get_effect(store, &format!("chat_queue:{agent_key}"), &queue_url);
    queue_active_session_live_journal(store);
}

pub fn queue_full_hydration(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    push_get_effect(store, "meta", "api/meta");
    push_get_effect(store, "startup_gate", "runtime/startup_gate");
    push_get_effect(store, "workspaces", "api/workspaces?summary=true");
    push_get_effect(store, "ui_state", "api/query/runtime/ui_state");
    push_get_effect(store, "agent_sessions", "agent/sessions?limit=15&includeArchived=false");
    let snap_url = state_snapshot_url(store, 60);
    push_get_effect(store, "state_snapshot", &snap_url);
    push_get_effect(
        store,
        "runtime_status",
        "api/runtime/status?includeTasks=false",
    );
    push_get_effect(store, "approvals", "api/approvals/inbox");
    push_get_effect(store, "ota_status", "api/daemon/update/status");
    queue_self_source_tech_master_sessions(store);
    let ak = store.active_agent_key.clone();
    queue_session_hydration(store, &ak);
}

pub(crate) fn queue_self_source_tech_master_sessions(store: &mut UiV2AppStore) {
    let Some(()) = store.live_sync_enabled.then_some(()) else { return; };
    let tm_keys: Vec<String> = store
        .projects
        .iter()
        .filter(|p| p.is_self_source)
        .map(|p| format!("{}:tech_master", p.id))
        .collect();
    for tm_key in tm_keys {
        let enc = urlencode_component(&tm_key);
        push_get_effect(
            store,
            &format!("agent_sessions:{tm_key}"),
            &format!("agent/sessions?agentKey={enc}&limit=15&includeArchived=false"),
        );
    }
}

pub fn queue_zterm_hydration(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    push_get_effect(store, "zterm_status", "api/zterm/status");
    push_get_effect(store, "zterm_machines", "api/zterm/machines");
}

pub fn queue_vscreen_hydration(store: &mut UiV2AppStore) {
    let Some(()) = (store.live_sync_enabled
        && (is_android_local_host_mode(&store.bootstrap) || is_storage_bridge_client(&store.bootstrap)))
        .then_some(())
    else {
        return;
    };
    push_get_effect(store, "vscreen_security", "api/android/device-security");
    let target = store.vscreen_state.target_device.trim().to_string();
    let path = mux2_lazy(
        target.is_empty(),
        || "api/vscreen/status".to_string(),
        || format!("api/vscreen/status?targetDevice={}", urlencode_component(&target)),
    );
    push_get_effect(store, "vscreen_status", &path);
}

pub fn on_settings_opened(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    push_get_effect(store, "providers_config", "api/providers");
    push_get_effect(store, "vault_list", "vault/list");
    push_get_effect(store, "daemon_permissions", "daemon/permissions");
    push_get_effect(store, "ota_status", "api/daemon/update/status");
    push_get_effect(store, "plugin_list", "api/query/plugin/list");
    push_get_effect(
        store,
        "plugin_receipts",
        "api/query/plugin/rehearsal_receipts?limit=20",
    );
    push_get_effect(store, "upgrade_inbox", "api/query/upgrade/inbox_list");
    push_get_effect(store, "cordis_graph", "api/query/plugin/cordis_graph");
    push_get_effect(store, "bedrock_health", "api/query/bedrock/health");
    push_get_effect(
        store,
        "bedrock_tunables",
        "api/query/runtime/bedrock_tunables",
    );
    push_get_effect(store, "safety_guard", "api/safety-guard");
    push_get_effect(store, "qqbot_status", "qqbot/status");
    when(is_storage_bridge_client(&store.bootstrap), || {
        push_get_effect(store, "android_storage_policy", "api/android/storage-policy");
        push_get_effect(store, "sandbox_status", "api/android/sandbox/status");
    });
    queue_zterm_hydration(store);
    when(is_android_local_host_mode(&store.bootstrap), || {
        queue_vscreen_hydration(store);
    });
    queue_mcp_hydration(store);
}

pub fn on_load_older_chat(store: &mut UiV2AppStore, agent_key: &str, before_seq: u64) {
    let Some(()) = (!(!store.live_sync_enabled || agent_key.trim().is_empty() || before_seq <= 1)).then_some(()) else { return; };
    let enc = urlencode_component(agent_key.trim());
    let sid_q = mux2_lazy(agent_key == store.active_agent_key && !store.active_session_id.trim().is_empty(), || { format!("&sessionId={}", urlencode_component(&store.active_session_id)) }, || { String::new() });
    push_get_effect(
        store,
        &format!("chat_older:{agent_key}"),
        &format!("api/chat/history?agentKey={enc}{sid_q}&beforeSeq={before_seq}&limit={SESSION_OLDER_CHUNK_LIMIT}"),
    );
}

pub fn queue_project_swarm_board(store: &mut UiV2AppStore) {
    let Some(()) = store.live_sync_enabled.then_some(()) else {
        return;
    };
    let pid = store.active_project_id.trim().to_string();
    let is_global = pid.is_empty() || pid == "global";
    let (tag, url) = mux2_lazy(
        is_global,
        || (
            "swarm_board:global".to_string(),
            "api/projects/global/swarm-board?scope=global&limit=60&includeRoster=true".to_string(),
        ),
        || {
            let enc_pid = urlencode_component(&pid);
            (
                format!("swarm_board:{pid}"),
                format!("api/projects/{enc_pid}/swarm-board?limit=60&includeRoster=true"),
            )
        },
    );
    push_get_effect(store, &tag, &url);
}

pub fn queue_swarm_board_for_root_task(store: &mut UiV2AppStore, root_task_id: &str) {
    let Some(()) = store.live_sync_enabled.then_some(()) else {
        return;
    };
    let root = root_task_id.trim();
    let Some(()) = (!root.is_empty()).then_some(()) else {
        return;
    };
    let pid = store
        .sse_store
        .tasks()
        .get(root)
        .and_then(|t| t.project_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| store.active_project_id.trim())
        .to_string();
    let Some(()) = (!pid.is_empty() && pid != "global").then_some(()) else {
        return;
    };
    let enc_pid = urlencode_component(&pid);
    let enc_root = urlencode_component(root);
    push_get_effect(
        store,
        &format!("swarm_board:{pid}:{root}"),
        &format!("api/projects/{enc_pid}/swarm-board?rootTaskId={enc_root}&limit=100&includeRoster=true"),
    );
}

pub fn on_project_selected(store: &mut UiV2AppStore, project_id: &str, explicit_agent_key: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let sid_opt = (explicit_agent_key == store.active_agent_key
        && !store.active_session_id.trim().is_empty())
    .then(|| store.active_session_id.clone());
    trim_session_slot_to_tail(store, explicit_agent_key, sid_opt.as_deref());
    queue_session_hydration(store, explicit_agent_key);
    when(store.active_center_tab == "design", || {
        let enc_pid = urlencode_component(project_id);
        push_get_effect(
            store,
            &format!("design:{project_id}"),
            &format!("design/list?projectId={enc_pid}"),
        );
    });
    when(store.active_center_tab == "board", || {
        queue_project_swarm_board(store);
    });
}

pub fn on_session_selected(store: &mut UiV2AppStore, agent_key: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let sid_opt = (agent_key == store.active_agent_key
        && !store.active_session_id.trim().is_empty())
    .then(|| store.active_session_id.clone());
    trim_session_slot_to_tail(store, agent_key, sid_opt.as_deref());
    queue_session_hydration(store, agent_key);
}

pub(crate) fn queue_usage_stats_refresh(store: &mut UiV2AppStore) {
    let Some(()) = store.live_sync_enabled.then_some(()) else {
        return;
    };
    let range = pipeline_runtime::operators::mux::mux2(
        crate::wire_tables::is_non_today_stats_range(store.stats_range.as_str()),
        store.stats_range.as_str(),
        "today",
    );
    let mut url = format!("api/stats/usage?range={range}");
    when(
        store.stats_scope == "project" && !store.active_project_id.is_empty(),
        || {
            url.push_str("&projectId=");
            url.push_str(&urlencode_component(&store.active_project_id));
        },
    );
    push_get_effect(store, "usage_stats", &url);
}

pub fn on_panel_opened(store: &mut UiV2AppStore, panel_tab: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let is_runtime = crate::wire_tables::is_runtime_overview_panel_tab(panel_tab);
    let is_design = panel_tab == "design";
    let is_bugs = panel_tab == "bugs";
    let is_agent_panel = crate::wire_tables::is_agent_collab_panel_tab(panel_tab);
    let is_patrol = panel_tab == "patrol";
    let is_memory = panel_tab == "memory";
    let is_browser = panel_tab == "browser";
    let is_stats = panel_tab == "stats";
    let is_nodes = panel_tab == "nodes";
    let is_workspaces = panel_tab == "workspaces";
    let is_providers = panel_tab == "providers";
    when(is_runtime, || {
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=60",
        );
    });
    when(is_providers, || {
        push_get_effect(store, "providers_config", "api/providers");
    });
    when(panel_tab == "board", || {
        queue_project_swarm_board(store);
    });
    when(is_design, || {
        let pid = store.active_project_id.clone();
        let has_pid = !pid.is_empty();
        when(has_pid, || {
            let enc_pid = urlencode_component(&pid);
            push_get_effect(
                store,
                &format!("design:{pid}"),
                &format!("design/list?projectId={enc_pid}"),
            );
        });
        when(!has_pid, || {
            push_get_effect(store, "design:global", "design/list");
        });
    });
    when(is_bugs, || {
        push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
    });
    when(is_agent_panel, || {
        let ak = store.active_agent_key.clone();
        let enc = urlencode_component(&ak);
        push_get_effect(
            store,
            &format!("agent_state:{ak}"),
            &format!("api/agents/{enc}/state"),
        );
    });
    when(is_patrol, || {
        push_get_effect(store, "patrol_jobs", "patrol/jobs");
        push_get_effect(store, "patrol_events", "api/patrol/events");
    });
    when(is_memory, || {
        push_get_effect(store, "memory", "api/memory/pending");
        push_get_effect(store, "memory_stored", "memory/stored");
    });
    when(is_browser, || {
        push_get_effect(store, "browser_nodes", "api/browser/nodes");
        queue_browser_frame_refresh(store);
    });
    when(is_stats, || {
        push_get_effect(store, "nodes", "api/nodes");
        push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
        queue_usage_stats_refresh(store);
    });
    when(is_nodes, || {
        push_get_effect(store, "nodes", "api/nodes");
        push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
    });
    when(is_workspaces, || {
        let cur = store.ws_dir_browser.current_path.trim();
        let fallback_parent = store
            .workspaces
            .iter()
            .map(|w| w.cwd.trim().trim_end_matches('/'))
            .find(|s| !s.is_empty())
            .map(|cwd| {
                mux_opt_lazy(
                    cwd.rfind('/'),
                    |idx| mux2_lazy(idx == 0, || "/".to_string(), || cwd[..idx].to_string()),
                    String::new,
                )
            })
            .unwrap_or_default();
        let initial_path = mux2_lazy(!cur.is_empty(), || cur.to_string(), || fallback_parent);
        store.ws_dir_browser.loading = true;
        store.ws_dir_browser.error = None;
        on_workspace_dir_browsed(store, &initial_path);
    });

}

pub fn on_workspace_dir_browsed(store: &mut UiV2AppStore, path: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let clean = path.trim();
    let subpath = mux2_lazy(
        clean.is_empty(),
        || "fs/dirs".to_string(),
        || format!("fs/dirs?path={}", urlencode_component(clean)),
    );
    push_get_effect(store, "fs_dirs", &subpath);
}

pub fn queue_browser_frame_refresh(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled || store.browser_state.session_id.is_empty())).then_some(()) else { return; };
    let dev = urlencode_component(&store.browser_state.device);
    let sid = urlencode_component(&store.browser_state.session_id);
    push_get_effect(
        store,
        "browser_frame",
        &format!("api/browser/frame?device={dev}&sessionId={sid}&quality=65"),
    );
}

pub fn on_task_drilled(store: &mut UiV2AppStore, task_id: &str) {
    let Some(()) = (!(!store.live_sync_enabled || task_id.trim().is_empty())).then_some(()) else { return; };
    when(!store.task_details.contains_key(task_id), || { let fallback_title = store
            .sse_store
            .get_task(task_id)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| task_id.to_string());
        store.task_details.insert(
            task_id.to_string(),
            TaskDetailView {
                task_id: task_id.to_string(),
                title: fallback_title,
                loading: true,
                ..TaskDetailView::default()
            },
        ); });
    let enc_tid = urlencode_component(task_id);
    push_get_effect(
        store,
        &format!("task_detail:{task_id}"),
        &format!("api/tasks/{enc_tid}?journalLimit=120"),
    );
}

pub fn on_markdown_preview_opened(store: &mut UiV2AppStore, raw_path: &str) {
    let Some(()) = (!(!store.live_sync_enabled || raw_path.trim().is_empty())).then_some(()) else { return; };
    let enc_path = urlencode_component(raw_path.trim());
    let cwd_param = store
        .active_project()
        .map(|p| p.cwd.as_str())
        .filter(|s| !s.is_empty())
        .map(|cwd| format!("&cwd={}", urlencode_component(cwd)))
        .unwrap_or_default();
    push_get_effect(
        store,
        &format!("fs_read:{raw_path}"),
        &format!("fs/read?path={enc_path}{cwd_param}"),
    );
}
