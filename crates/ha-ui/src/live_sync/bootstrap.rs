use super::*;

pub fn clear_demo_seeds_for_live_mode(store: &mut UiV2AppStore) {
    store.workspaces.clear();
    store.projects.clear();
    store.global_agents.clear();
    store.hosts.clear();
    store.node_metrics.clear();
    store.provider_pool.clear();
    store.default_provider_id.clear();
    store.default_model_id.clear();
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
    store.chat_has_more.clear();
    store.task_details.clear();
    store.active_intakes.clear();
    store.task_live_telemetry.clear();
    store.task_runtime_status.clear();
    store.agent_runtime_status.clear();
    store.pending_submission = None;
    store.tickets.clear();
    store.patrol_items.clear();
    store.design_sessions.clear();
    store.allowed_paths.clear();
    store.agent_primary_path.clear();
    store.agent_sandbox_mode.clear();
    store.pending_images.clear();
    store.queued_prompts.clear();
    store.queued_prompt_items.clear();
    store.approval_items.clear();
    store.approval_selection.clear();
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
    store.browser_state = BrowserLiveState::default();
    store.startup_gate_reason = None;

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
    store.live_hydrating = true;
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
    if let Some(c) = v.get("capabilities") {
        let b = |k: &str, d: bool| c.get(k).and_then(Value::as_bool).unwrap_or(d);
        capabilities.remote_ui_only = b("remoteUiOnly", false);
        capabilities.can_host_local_daemon = b("canHostLocalDaemon", false);
        capabilities.supports_native_notifications = b("supportsNativeNotifications", false);
        capabilities.supports_clipboard_images = b("supportsClipboardImages", true);
        capabilities.supports_endpoint_switcher = b("supportsEndpointSwitcher", true);
        capabilities.supports_external_links = b("supportsExternalLinks", false);
        capabilities.supports_global_floating_window = b("supportsGlobalFloatingWindow", false);
        capabilities.supports_inbound_share = b("supportsInboundShare", false);
    }
    let mut endpoints = Vec::new();
    if let Some(arr) = v.get("endpoints").and_then(Value::as_array) {
        for ep in arr {
            let base_url = ep
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if base_url.is_empty() {
                continue;
            }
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
    }
    ClientBootstrap {
        protocol_version: proto,
        platform,
        mode,
        capabilities,
        active_endpoint,
        endpoints,
    }
}

pub(crate) fn push_get_effect(store: &mut UiV2AppStore, tag: &str, api_subpath: &str) {
    let tok = effective_bearer(store).map(str::to_string);
    if let Ok(request) = build_query_get_request(&store.live_base_url, tok.as_deref(), api_subpath)
    {
        if let Some(existing) = store.pending_http_effects.iter_mut().find(|e| e.tag == tag) {
            existing.request = request;
        } else {
            store.pending_http_effects.push(HostHttpEffect {
                tag: tag.to_string(),
                request,
            });
        }
    }
}

pub(crate) fn push_post_raw(
    store: &mut UiV2AppStore,
    tag: &str,
    api_path: &str,
    route_key: &str,
    body_json: String,
) {
    let tok = effective_bearer(store).map(str::to_string);
    if let Ok(request) = build_raw_post_request(
        &store.live_base_url,
        tok.as_deref(),
        api_path,
        route_key,
        body_json,
    ) {
        store.pending_http_effects.push(HostHttpEffect {
            tag: tag.to_string(),
            request,
        });
    }
}

pub(crate) fn push_put_raw(
    store: &mut UiV2AppStore,
    tag: &str,
    api_path: &str,
    route_key: &str,
    body_json: String,
) {
    let tok = effective_bearer(store).map(str::to_string);
    if let Ok(request) = build_raw_put_request(
        &store.live_base_url,
        tok.as_deref(),
        api_path,
        route_key,
        body_json,
    ) {
        if let Some(existing) = store.pending_http_effects.iter_mut().find(|e| e.tag == tag) {
            existing.request = request;
        } else {
            store.pending_http_effects.push(HostHttpEffect {
                tag: tag.to_string(),
                request,
            });
        }
    }
}

pub(crate) fn push_delete_raw(
    store: &mut UiV2AppStore,
    tag: &str,
    api_path: &str,
    route_key: &str,
) {
    let tok = effective_bearer(store).map(str::to_string);
    if let Ok(request) =
        build_raw_delete_request(&store.live_base_url, tok.as_deref(), api_path, route_key)
    {
        store.pending_http_effects.push(HostHttpEffect {
            tag: tag.to_string(),
            request,
        });
    }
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
    match active_workspace_cwd(store) {
        Some(cwd) => format!("?workspaceCwd={}", urlencode_component(cwd)),
        None => String::new(),
    }
}

pub fn queue_mcp_hydration(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    let qs = active_workspace_cwd_query(store);
    push_get_effect(store, "mcp_servers", &format!("api/mcp/servers{qs}"));
    push_get_effect(
        store,
        "mcp_candidates",
        &format!("api/mcp/external-candidates{qs}"),
    );
}

pub fn on_composer_inject_opened(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    queue_mcp_hydration(store);
}

pub(crate) fn write_json_value_no_float(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else {
                out.push('0');
            }
        }
        Value::String(s) => out.push_str(&q(s)),
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_value_no_float(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, val)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&q(k));
                out.push(':');
                write_json_value_no_float(val, out);
            }
            out.push('}');
        }
    }
}

pub(crate) fn serialize_safety_guard_body(store: &UiV2AppStore) -> String {
    let en = store.remote_flags.sandbox_fence_on;
    if let Some(Value::Object(orig)) = store.safety_guard_raw_config.as_ref() {
        let mut out = String::with_capacity(256);
        out.push('{');
        out.push_str("\"enabled\":");
        out.push_str(if en { "true" } else { "false" });
        for (k, val) in orig {
            if k == "enabled" {
                continue;
            }
            out.push(',');
            out.push_str(&q(k));
            out.push(':');
            if k == "enforceWorkspaceWriteFence" {
                out.push_str(if en { "true" } else { "false" });
            } else {
                write_json_value_no_float(val, &mut out);
            }
        }
        out.push('}');
        out
    } else {
        format!("{{\"enabled\":{}}}", if en { "true" } else { "false" })
    }
}

pub(crate) fn q(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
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
    if !extra_fields_json.is_empty() {
        body.push(',');
        body.push_str(extra_fields_json);
    }
    body.push('}');
    let enc_res = urlencode_component(resource);
    let enc_id = urlencode_component(target_id);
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
    if let Some(boot) = bootstrap {
        store.bootstrap = boot;
    }
    if let Some(tok) = bearer_override.map(str::trim) {
        if !tok.is_empty() {
            store.conn.bearer_token = tok.to_string();
        }
    } else {
        store.conn.bearer_token.clear();
    }

    let candidate_base = base_url_override
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "local")
        .map(str::to_string)
        .or_else(|| {
            let b = store.bootstrap.active_endpoint.trim();
            (!b.is_empty()).then(|| b.to_string())
        });

    if let Some(raw_ep) = candidate_base {
        if let Ok(norm) = normalize_daemon_endpoint(&raw_ep) {
            let _profile = store.conn.set_endpoint(&norm);
            store.live_base_url = norm;
        }
    } else {
        store.live_base_url.clear();
    }

    store.sse_stream_url = Some(build_sse_events_url(&store.live_base_url));
    queue_full_hydration(store);
}

pub(crate) fn find_primary_live_task_id_for_session(store: &UiV2AppStore) -> Option<String> {
    let ak = store.active_agent_key.as_str();
    let pid = store.active_project_id.as_str();
    let tasks = store.sse_store.tasks();
    let is_global_session = store.scene == crate::ops::PrimaryScene::CeoOriginHome || ak.starts_with("global:");
    let matches_agent = |t: &TaskSnapshot| {
        t.agent_key.as_deref() == Some(ak) || t.current_owner.as_deref() == Some(ak)
    };
    let matches_lane = |t: &TaskSnapshot| {
        if is_global_session {
            store.task_belongs_to_active_session_lane(t)
        } else {
            !pid.is_empty() && store.task_belongs_to_active_session_lane(t)
        }
    };
    tasks
        .values()
        .find(|t| !t.archived && t.status == TaskStatus::Running && matches_agent(t))
        .or_else(|| {
            tasks
                .values()
                .find(|t| !t.archived && t.status == TaskStatus::Running && matches_lane(t))
        })
        .or_else(|| {
            tasks.values().find(|t| {
                !t.archived
                    && matches!(t.status, TaskStatus::Queued | TaskStatus::Created | TaskStatus::Waiting)
                    && matches_agent(t)
            })
        })
        .or_else(|| {
            tasks.values().find(|t| {
                !t.archived
                    && matches!(t.status, TaskStatus::Queued | TaskStatus::Created)
                    && matches_lane(t)
            })
        })
        .map(|t| t.task_id.clone())
}

pub(crate) fn find_top_live_task_ids_for_session(
    store: &UiV2AppStore,
    limit: usize,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let ak = store.active_agent_key.as_str();
    let pid = store.active_project_id.as_str();
    let is_global_session =
        store.scene == crate::ops::PrimaryScene::CeoOriginHome || ak.starts_with("global:");
    let mut cands: Vec<&TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            !t.archived
                && t.status.is_live()
                && (t.agent_key.as_deref() == Some(ak)
                    || t.current_owner.as_deref() == Some(ak)
                    || if is_global_session {
                        store.task_belongs_to_active_session_lane(t)
                    } else {
                        !pid.is_empty() && store.task_belongs_to_active_session_lane(t)
                    })
        })
        .collect();
    cands.sort_by(|a, b| {
        let rank = |t: &TaskSnapshot| -> (u8, u8, u8, std::cmp::Reverse<String>, String) {
            let attn = crate::ops::classify_task_timeline_bucket(t)
                == crate::ops::TaskTimelineBucket::Attention;
            let rt = store.task_runtime_status.get(&t.task_id).copied();
            let working = crate::ops::task_effective_dot_css_class(t, rt) == "live";
            let is_lead = t.subagent_role.is_none();
            (
                u8::from(!attn),
                u8::from(!working),
                u8::from(!is_lead),
                std::cmp::Reverse(t.updated_at.clone()),
                t.task_id.clone(),
            )
        };
        rank(a).cmp(&rank(b))
    });
    if cands.len() <= limit {
        return cands.into_iter().map(|t| t.task_id.clone()).collect();
    }
    let mut picked: Vec<&TaskSnapshot> = Vec::with_capacity(limit);
    let first = cands[0];
    picked.push(first);
    if limit >= 2 {
        if let Some(worker) = cands
            .iter()
            .copied()
            .find(|t| t.task_id != first.task_id && t.subagent_role.is_some())
        {
            picked.push(worker);
        }
        for t in cands {
            if picked.len() >= limit {
                break;
            }
            if !picked.iter().any(|p| p.task_id == t.task_id) {
                picked.push(t);
            }
        }
    }
    picked.into_iter().map(|t| t.task_id.clone()).collect()
}

pub(crate) fn queue_active_session_live_journal(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    for tid in find_top_live_task_ids_for_session(store, 2) {
        let enc_tid = urlencode_component(&tid);
        push_get_effect(
            store,
            &format!("live_journal:{tid}"),
            &format!("api/tasks/{enc_tid}"),
        );
    }
}

pub fn queue_session_hydration(store: &mut UiV2AppStore, agent_key: &str) {
    if !store.live_sync_enabled || agent_key.trim().is_empty() {
        return;
    }
    let enc = urlencode_component(agent_key.trim());
    push_get_effect(
        store,
        &format!("chat:{agent_key}"),
        &format!("api/chat/history?agentKey={enc}&limit={SESSION_INITIAL_TAIL_LIMIT}"),
    );
    push_get_effect(
        store,
        &format!("agent_state:{agent_key}"),
        &format!("api/agents/{enc}/state"),
    );
    push_get_effect(
        store,
        &format!("debug_ctx:{agent_key}"),
        &format!("api/agents/{enc}/debug-context"),
    );
    push_get_effect(
        store,
        &format!("chat_queue:{agent_key}"),
        &format!("chat/queue?agentKey={enc}"),
    );
    queue_active_session_live_journal(store);
}

pub fn queue_full_hydration(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    push_get_effect(store, "meta", "api/meta");
    push_get_effect(store, "startup_gate", "runtime/startup_gate");
    push_get_effect(store, "workspaces", "api/workspaces");
    push_get_effect(store, "providers_config", "api/providers");
    push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
    push_get_effect(
        store,
        "state_snapshot",
        "api/state/snapshot?activeLimit=150",
    );
    push_get_effect(
        store,
        "runtime_status",
        "api/runtime/status?includeTasks=true&limit=150",
    );
    push_get_effect(store, "approvals", "api/approvals/inbox");
    push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
    push_get_effect(store, "memory", "api/memory/pending");
    push_get_effect(store, "ota_status", "api/daemon/update/status");
    push_get_effect(store, "safety_guard", "api/safety-guard");
    push_get_effect(store, "daemon_permissions", "daemon/permissions");
    push_get_effect(store, "qqbot_status", "qqbot/status");
    queue_mcp_hydration(store);
    let ak = store.active_agent_key.clone();
    queue_session_hydration(store, &ak);
}

pub fn on_settings_opened(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    push_get_effect(store, "providers_config", "api/providers");
    push_get_effect(store, "vault_list", "vault/list");
    push_get_effect(store, "daemon_permissions", "daemon/permissions");
    push_get_effect(store, "ota_status", "api/daemon/update/status");
    push_get_effect(store, "safety_guard", "api/safety-guard");
    push_get_effect(store, "qqbot_status", "qqbot/status");
    queue_mcp_hydration(store);
}

pub fn on_load_older_chat(store: &mut UiV2AppStore, agent_key: &str, before_seq: u64) {
    if !store.live_sync_enabled || agent_key.trim().is_empty() || before_seq <= 1 {
        return;
    }
    let enc = urlencode_component(agent_key.trim());
    push_get_effect(
        store,
        &format!("chat_older:{agent_key}"),
        &format!("api/chat/history?agentKey={enc}&beforeSeq={before_seq}&limit={SESSION_OLDER_CHUNK_LIMIT}"),
    );
}

pub fn on_project_selected(store: &mut UiV2AppStore, project_id: &str, explicit_agent_key: &str) {
    if !store.live_sync_enabled {
        return;
    }
    queue_session_hydration(store, explicit_agent_key);
    queue_mcp_hydration(store);
    let enc_pid = urlencode_component(project_id);
    push_get_effect(
        store,
        &format!("design:{project_id}"),
        &format!("design/list?projectId={enc_pid}"),
    );
}

pub fn on_session_selected(store: &mut UiV2AppStore, agent_key: &str) {
    if !store.live_sync_enabled {
        return;
    }
    queue_session_hydration(store, agent_key);
}

pub fn on_panel_opened(store: &mut UiV2AppStore, panel_tab: &str) {
    if !store.live_sync_enabled {
        return;
    }
    match panel_tab {
        "board" | "graph" | "overview" => {
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
        }
        "design" => {
            let pid = store.active_project_id.clone();
            if !pid.is_empty() {
                let enc_pid = urlencode_component(&pid);
                push_get_effect(
                    store,
                    &format!("design:{pid}"),
                    &format!("design/list?projectId={enc_pid}"),
                );
            } else {
                push_get_effect(store, "design:global", "design/list");
            }
        }
        "bugs" => {
            push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        }
        "tickets" | "inbox" | "members" => {
            let ak = store.active_agent_key.clone();
            let enc = urlencode_component(&ak);
            push_get_effect(
                store,
                &format!("agent_state:{ak}"),
                &format!("api/agents/{enc}/state"),
            );
        }
        "patrol" => {
            push_get_effect(store, "patrol_jobs", "patrol/jobs");
            push_get_effect(store, "patrol_events", "api/patrol/events");
        }
        "memory" => {
            push_get_effect(store, "memory", "api/memory/pending");
            push_get_effect(store, "memory_stored", "memory/stored");
        }
        "browser" => {
            push_get_effect(store, "browser_nodes", "api/browser/nodes");
            queue_browser_frame_refresh(store);
        }
        "stats" => {
            push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
            push_get_effect(store, "usage_stats", "api/stats/usage?range=today");
        }
        _ => {}
    }
}

pub fn queue_browser_frame_refresh(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled || store.browser_state.session_id.is_empty() {
        return;
    }
    let dev = urlencode_component(&store.browser_state.device);
    let sid = urlencode_component(&store.browser_state.session_id);
    push_get_effect(
        store,
        "browser_frame",
        &format!("api/browser/frame?device={dev}&sessionId={sid}&quality=65"),
    );
}

pub fn on_task_drilled(store: &mut UiV2AppStore, task_id: &str) {
    if !store.live_sync_enabled || task_id.trim().is_empty() {
        return;
    }
    if !store.task_details.contains_key(task_id) {
        let fallback_title = store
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
        );
    }
    let enc_tid = urlencode_component(task_id);
    push_get_effect(
        store,
        &format!("task_detail:{task_id}"),
        &format!("api/tasks/{enc_tid}"),
    );
}

pub fn on_markdown_preview_opened(store: &mut UiV2AppStore, raw_path: &str) {
    if !store.live_sync_enabled || raw_path.trim().is_empty() {
        return;
    }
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
