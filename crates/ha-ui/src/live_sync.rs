//! Live Kernel Data-Plane Hydration, Effect Builder & SSE Delta Reducer for `crates/ha-ui` (`/v2/`).
//!
//! Connects `UiV2AppStore` (`store.rs`) end-to-end to the real `ha-server` HTTP/SSE endpoints via
//! `O03 http_op_client`, `O04 sse_delta_sync_op`, and `O05 client_bridge_op` with zero mock data
//! leakage in live mode, zero float formatting (`flt2dec`), and zero `TaskSnapshot::clone` bloat.

use crate::icons::DotSemantic;
use crate::micro_chips::{DiscoveredHostNode, PresentItem, ToolTraceItem};
use crate::ops::{
    build_query_get_request, build_raw_post_request, build_raw_put_request, build_sse_events_url,
    classify_http_response_issue, is_bridge_command_supported, normalize_daemon_endpoint,
    BootstrapEndpointEntry, BridgeCommand, ClientBootstrap, ClientCapabilities, ClientPlatform,
    ConnProfileKind, HostHttpEffect, CLIENT_BRIDGE_PROTOCOL_VERSION,
};
use crate::store::{
    AgentSessionEntry, ApprovalInboxItem, AskUserCard, BrowserLiveState, BugLedgerItem,
    CheckpointNodeEntry, ConversationTurnEntry, DaemonPermissionRow, DesignSessionRow,
    MemoryReviewItem, NodeMetricRow, PatrolStatusRow, ProviderPoolOption, TargetTaskRef,
    TaskDetailView, TicketLedgerRow, UiV2AppStore, UsageStatsSummary, VaultEntryRow,
    WorkspaceEntryRow, WorkspaceProjectEntry,
};
use ha_types::{ReviewReceipt, SubagentRole, TaskCategory, TaskSnapshot, TaskStatus};
use serde_json::Value;
use std::collections::BTreeMap;

fn urlencode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0f;
            out.push(char::from(if hi < 10 { b'0' + hi } else { b'A' + (hi - 10) }));
            out.push(char::from(if lo < 10 { b'0' + lo } else { b'A' + (lo - 10) }));
        }
    }
    out
}

fn effective_bearer(store: &UiV2AppStore) -> Option<&str> {
    let raw = store.conn.bearer_token.trim();
    if raw.is_empty() || raw.contains('•') || raw == "ha_live_9f2a7c04e8b1c810" {
        None
    } else {
        Some(raw)
    }
}

fn fmt_tenths_k(tokens: u64) -> String {
    let t = tokens / 100;
    format!("{}.{}K", t / 10, t % 10)
}

fn fmt_bytes_gb_int(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / (1024 * 1024 * 1024);
    format!("{}.{}", tenths / 10, tenths % 10)
}

fn fmt_compact_num(n: u64) -> String {
    if n >= 1_000_000 {
        let m_tenths = n / 100_000;
        format!("{}.{}M", m_tenths / 10, m_tenths % 10)
    } else if n >= 10_000 {
        fmt_tenths_k(n)
    } else {
        n.to_string()
    }
}

fn value_as_u64_rounded(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_i64()
            .and_then(|i| u64::try_from(i.max(0)).ok())
            .or_else(|| v.as_f64().map(|f| if f > 0.0 { f as u64 } else { 0 }))
    })
}

/// Clears all offline unit-test demo fixtures when booting in real `live_sync: true` mode so `/v2/`
/// never displays mock projects, mock turns, mock queued prompts, or mock tasks.
pub fn clear_demo_seeds_for_live_mode(store: &mut UiV2AppStore) {
    store.workspaces.clear();
    store.projects.clear();
    store.global_agents.clear();
    store.hosts.clear();
    store.node_metrics.clear();
    store.provider_pool.clear();
    store.sse_store = crate::ops::SseDeltaStore::new();
    store.ceo_turns.clear();
    store.project_turns.clear();
    store.session_turns.clear();
    store.chat_oldest_seq.clear();
    store.chat_has_more.clear();
    store.task_details.clear();
    store.tickets.clear();
    store.patrol_items.clear();
    store.design_sessions.clear();
    store.allowed_paths.clear();
    store.agent_primary_path.clear();
    store.agent_sandbox_mode.clear();
    store.pending_images.clear();
    store.queued_prompts.clear();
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

fn push_get_effect(store: &mut UiV2AppStore, tag: &str, api_subpath: &str) {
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

fn push_post_raw(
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

fn push_put_raw(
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

fn write_json_value_no_float(v: &Value, out: &mut String) {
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

fn serialize_safety_guard_body(store: &UiV2AppStore) -> String {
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

fn q(raw: &str) -> String {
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

fn push_op_json(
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

pub fn queue_session_hydration(store: &mut UiV2AppStore, agent_key: &str) {
    if !store.live_sync_enabled || agent_key.trim().is_empty() {
        return;
    }
    let enc = urlencode_component(agent_key.trim());
    push_get_effect(
        store,
        &format!("chat:{agent_key}"),
        &format!("api/chat/history?agentKey={enc}&limit=60"),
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
}

pub fn queue_full_hydration(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    push_get_effect(store, "meta", "api/meta");
    push_get_effect(store, "startup_gate", "runtime/startup_gate");
    push_get_effect(store, "workspaces", "api/workspaces");
    push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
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
    let ak = store.active_agent_key.clone();
    queue_session_hydration(store, &ak);
}

pub fn on_settings_opened(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    push_get_effect(store, "vault_list", "vault/list");
    push_get_effect(store, "daemon_permissions", "daemon/permissions");
    push_get_effect(store, "ota_status", "api/daemon/update/status");
    push_get_effect(store, "safety_guard", "api/safety-guard");
    push_get_effect(store, "qqbot_status", "qqbot/status");
}

pub fn on_load_older_chat(store: &mut UiV2AppStore, agent_key: &str, before_seq: u64) {
    if !store.live_sync_enabled || agent_key.trim().is_empty() || before_seq <= 1 {
        return;
    }
    let enc = urlencode_component(agent_key.trim());
    push_get_effect(
        store,
        &format!("chat_older:{agent_key}"),
        &format!("api/chat/history?agentKey={enc}&beforeSeq={before_seq}&limit=40"),
    );
}

pub fn on_project_selected(store: &mut UiV2AppStore, project_id: &str, explicit_agent_key: &str) {
    if !store.live_sync_enabled {
        return;
    }
    queue_session_hydration(store, explicit_agent_key);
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

pub fn on_prompt_submitted(
    store: &mut UiV2AppStore,
    prompt_body: &str,
    target_ref: Option<&TargetTaskRef>,
    images: &[(String, String)],
) {
    if !store.live_sync_enabled {
        return;
    }
    if images.is_empty() {
        if let Some(tref) = target_ref.filter(|r| r.mode == "instruct") {
            let is_live = store
                .sse_store
                .get_task(&tref.task_id)
                .is_some_and(|t| t.status.is_live());
            if is_live {
                let enc_tid = urlencode_component(&tref.task_id);
                let steer_json = format!("{{\"directive\":{}}}", q(prompt_body));
                push_post_raw(
                    store,
                    "chat_send",
                    &format!("api/tasks/{enc_tid}/steer"),
                    "task.steer",
                    steer_json,
                );
                return;
            }
        }
    }

    let ak = store.active_agent_key.clone();
    let mut body = String::with_capacity(prompt_body.len() + 128);
    body.push_str("{\"agentKey\":");
    body.push_str(&q(&ak));
    if let Some(tref) = target_ref {
        body.push_str(",\"taskId\":");
        body.push_str(&q(&tref.task_id));
    }
    body.push_str(",\"input\":");
    body.push_str(&q(prompt_body));
    if !images.is_empty() {
        body.push_str(",\"images\":[");
        for (i, (mt, raw_data)) in images.iter().enumerate() {
            if i > 0 {
                body.push(',');
            }
            let clean_mt = if mt.trim().is_empty() {
                "image/png"
            } else {
                mt.trim()
            };
            let trimmed = raw_data.trim();
            let data_url = if trimmed.starts_with("data:") {
                trimmed.to_string()
            } else {
                format!("data:{clean_mt};base64,{trimmed}")
            };
            body.push_str("{\"mimeType\":");
            body.push_str(&q(clean_mt));
            body.push_str(",\"dataUrl\":");
            body.push_str(&q(&data_url));
            body.push('}');
        }
        body.push(']');
    }
    body.push('}');
    push_post_raw(store, "chat_send", "api/chat", "chat.send", body);
}

pub fn on_turn_rerun(store: &mut UiV2AppStore, seq: u64, prompt: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let ak = store.active_agent_key.clone();
    push_op_json(
        store,
        &format!("op:agent.session_rerun:{ak}"),
        "agent",
        &ak,
        "session_rerun",
        &format!("\"seq\":{seq},\"input\":{}", q(prompt)),
    );
}

pub fn on_ask_user_resolved(store: &mut UiV2AppStore, turn_id: &str, chosen_option: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let task_id = turn_id.strip_prefix("task-").unwrap_or(turn_id);
    push_op_json(
        store,
        &format!("op:task.approve:{task_id}"),
        "task",
        task_id,
        "approve",
        &format!(
            "\"decision\":\"approve\",\"actor\":\"human\",\"note\":{}",
            q(chosen_option)
        ),
    );
}

pub fn on_task_op_dispatched(store: &mut UiV2AppStore, task_id: &str, op: &str) {
    if !store.live_sync_enabled {
        return;
    }
    match op {
        "accept_close" => {
            push_op_json(
                store,
                &format!("op:task.close:{task_id}"),
                "task",
                task_id,
                "close",
                "\"actor\":\"user\",\"note\":\"UI V2 验收关闭\"",
            );
        }
        "stop" => {
            push_op_json(
                store,
                &format!("op:task.stop:{task_id}"),
                "task",
                task_id,
                "stop",
                "\"reason\":\"stopped from UI V2\"",
            );
        }
        "resume" | "reopen" | "archive" | "unarchive" | "remove" | "audit" => {
            push_op_json(
                store,
                &format!("op:task.{op}:{task_id}"),
                "task",
                task_id,
                op,
                "",
            );
            store.remote_flags.status_notice =
                Some(format!("已对任务 `{task_id}` 执行 `{op}`"));
        }
        "inspect_stall" => {
            push_op_json(
                store,
                &format!("op:task.inspect_stall:{task_id}"),
                "task",
                task_id,
                "inspect_stall",
                "\"target\":\"superior\"",
            );
            store.remote_flags.status_notice =
                Some(format!("已发起任务 `{task_id}` 停滞诊断"));
        }
        "approve" | "reject" => {
            push_op_json(
                store,
                &format!("op:task.approve:{task_id}"),
                "task",
                task_id,
                "approve",
                &format!("\"decision\":{},\"actor\":\"human\"", q(op)),
            );
        }
        _ => {}
    }
}

pub fn on_workspace_created(store: &mut UiV2AppStore, name: &str, cwd: &str) {
    if !store.live_sync_enabled {
        return;
    }
    push_op_json(
        store,
        "op:workspace.create",
        "workspace",
        "new",
        "create",
        &format!("\"name\":{},\"cwd\":{}", q(name), q(cwd)),
    );
}

pub fn on_allowed_path_added(store: &mut UiV2AppStore, path: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let ak = store.active_agent_key.clone();
    push_op_json(
        store,
        "op:agent.add_path",
        "agent",
        &ak,
        "add_path",
        &format!("\"path\":{}", q(path)),
    );
}

pub fn on_provider_defaults_changed(store: &mut UiV2AppStore, provider_id: &str, model: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let mut extra = format!("\"defaultProvider\":{}", q(provider_id));
    let clean_m = model.trim();
    if !clean_m.is_empty() && clean_m != "加载中..." {
        extra.push_str(&format!(",\"defaultModel\":{}", q(clean_m)));
    }
    if store.provider_model.project_override_enabled
        && !store.active_project_id.is_empty()
        && store.active_project_id != "global"
    {
        extra.push_str(&format!(",\"projectId\":{}", q(&store.active_project_id)));
    }
    push_op_json(
        store,
        "op:provider.set_defaults",
        "provider",
        "defaults",
        "set_defaults",
        &extra,
    );
}

pub fn on_triage_submitted(
    store: &mut UiV2AppStore,
    domain: &str,
    picked_ids: &[String],
    approve: bool,
) {
    if !store.live_sync_enabled || picked_ids.is_empty() {
        return;
    }
    match domain {
        "approvals" => {
            let decision = if approve { "approve" } else { "reject" };
            let mut items_json = String::from("\"actor\":\"human\",\"items\":[");
            for (i, id) in picked_ids.iter().enumerate() {
                if i > 0 {
                    items_json.push(',');
                }
                items_json.push_str(&format!(
                    "{{\"taskId\":{},\"decision\":{}}}",
                    q(id),
                    q(decision)
                ));
            }
            items_json.push(']');
            push_op_json(
                store,
                "op:approval_inbox.resolve",
                "approval_inbox",
                "batch",
                "resolve",
                &items_json,
            );
        }
        "bugs" if approve => {
            let mut ids_json = String::from("\"actor\":\"human\",\"bugIds\":[");
            for (i, id) in picked_ids.iter().enumerate() {
                if i > 0 {
                    ids_json.push(',');
                }
                ids_json.push_str(&q(id));
            }
            ids_json.push(']');
            push_op_json(
                store,
                "op:bug.dispatch_batch",
                "bug",
                "batch",
                "dispatch_batch",
                &ids_json,
            );
        }
        "memory" => {
            let op_name = if approve { "approve" } else { "remove" };
            for id in picked_ids {
                push_op_json(
                    store,
                    &format!("op:memory.{op_name}:{id}"),
                    "memory",
                    id,
                    op_name,
                    "",
                );
            }
        }
        _ => {}
    }
}

pub fn on_global_pause_toggled(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    if store.remote_flags.global_paused {
        push_op_json(
            store,
            "op:runtime.stop_all",
            "runtime",
            "global",
            "stop_all",
            "\"reason\":\"UI V2 emergency pause\"",
        );
    } else {
        push_op_json(
            store,
            "op:runtime.resume_all",
            "runtime",
            "global",
            "resume_all",
            "",
        );
    }
}

pub fn on_remote_flag_toggled(store: &mut UiV2AppStore, flag: &str) {
    if !store.live_sync_enabled {
        return;
    }
    match flag {
        "sandbox_fence" => {
            let body = serialize_safety_guard_body(store);
            push_put_raw(
                store,
                "put:safety_guard",
                "api/safety-guard",
                "system.safety_guard.put",
                body,
            );
        }
        "low_power" => {
            let en = if store.remote_flags.low_power_mode {
                "true"
            } else {
                "false"
            };
            push_op_json(
                store,
                "op:system.set_power_mode",
                "system",
                "local",
                "set_power_mode",
                &format!("\"enabled\":{en}"),
            );
        }
        "apply_ota" => {
            let rel_opt = store
                .remote_flags
                .ota_staged_release_id
                .clone()
                .or_else(|| store.remote_flags.ota_staged_version.clone());
            if let Some(rel_id) = rel_opt {
                push_op_json(
                    store,
                    "op:daemon.apply_update_restart",
                    "daemon",
                    "local",
                    "apply_update_restart",
                    &format!("\"expectedReleaseId\":{}", q(&rel_id)),
                );
            } else {
                store.remote_flags.status_notice =
                    Some("当前没有待切换的已校验热更新包".to_string());
            }
        }
        "qq_gateway" => {
            let op = if store.remote_flags.qq_gateway_on {
                "gateway_start"
            } else {
                "gateway_stop"
            };
            push_op_json(
                store,
                &format!("op:qqbot.{op}"),
                "qqbot",
                "global",
                op,
                "",
            );
        }
        _ => {}
    }
}

fn normalize_ticket_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "simple" => "simple",
        "fast" => "fast",
        "search" => "search",
        "discussion" => "discussion",
        "bug" => "bug",
        "debug" => "debug",
        "feature" => "feature",
        "dev" => "dev",
        "work" => "work",
        _ => "feature",
    }
}

/// Unified table-aligned dispatcher for V1 parity domain operations across all panels and settings.
pub fn on_generic_backend_op(
    store: &mut UiV2AppStore,
    resource: &str,
    target_id: &str,
    op: &str,
    arg1: &str,
    arg2: &str,
    arg3: &str,
) {
    match (resource, op) {
        ("runtime", "resolve_startup_gate") => {
            let allow = arg1 == "true" || arg1 == "1";
            store.startup_gate_reason = None;
            store.remote_flags.status_notice = Some(
                if allow {
                    "已放行启动推理门禁，恢复自动推理"
                } else {
                    "已确认保持暂停空闲模式"
                }
                .to_string(),
            );
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:runtime.resolve_startup_gate",
                    "runtime",
                    "global",
                    "resolve_startup_gate",
                    &format!("\"allowInference\":{}", if allow { "true" } else { "false" }),
                );
            }
        }
        ("runtime", "stop_agent") => {
            let ak = if target_id.is_empty() {
                store.active_agent_key.clone()
            } else {
                target_id.to_string()
            };
            store.remote_flags.status_notice = Some(format!("已发送停止指令给会话 `{ak}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:runtime.stop_agent:{ak}"),
                    "runtime",
                    &ak,
                    "stop_agent",
                    &format!("\"agentKey\":{},\"reason\":\"ui-v2-stop\"", q(&ak)),
                );
            }
        }
        ("runtime", "set_busy_input_mode") => {
            let mode = if arg1 == "steer" { "steer" } else { "queue" };
            store.busy_input_mode = mode.to_string();
            store.remote_flags.status_notice =
                Some(format!("忙碌输入策略已切换为 `{mode}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:runtime.set_busy_input_mode",
                    "runtime",
                    "global",
                    "set_busy_input_mode",
                    &format!("\"mode\":{}", q(mode)),
                );
            }
        }
        ("agent", "session_fork") => {
            if let Ok(seq) = arg1.parse::<u64>() {
                let ak = store.active_agent_key.clone();
                store.remote_flags.status_notice =
                    Some(format!("已从序号 #{seq} 创建分叉会话分支"));
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        &format!("op:agent.session_fork:{ak}"),
                        "agent",
                        &ak,
                        "session_fork",
                        &format!("\"seq\":{seq}"),
                    );
                }
            }
        }
        ("agent", "remove_path") => {
            let clean = arg1.trim();
            if !clean.is_empty() {
                store.allowed_paths.retain(|p| p != clean);
                store.remote_flags.status_notice =
                    Some(format!("已移除免审批目录 `{clean}`"));
                if store.live_sync_enabled {
                    let ak = store.active_agent_key.clone();
                    push_op_json(
                        store,
                        "op:agent.remove_path",
                        "agent",
                        &ak,
                        "remove_path",
                        &format!("\"path\":{}", q(clean)),
                    );
                }
            }
        }
        ("agent", "pause") => {
            let paused = arg1 == "true" || arg1 == "1";
            store.remote_flags.status_notice = Some(format!(
                "已{} Agent `{target_id}`",
                if paused { "暂停" } else { "恢复" }
            ));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:agent.pause:{target_id}"),
                    "agent",
                    target_id,
                    "pause",
                    &format!("\"paused\":{}", if paused { "true" } else { "false" }),
                );
            }
        }
        ("agent", "comm") => {
            let to_ak = arg1.trim();
            let body = arg2.trim();
            if !to_ak.is_empty() && !body.is_empty() {
                let from_ak = store.active_agent_key.clone();
                let subj = if arg3.trim().is_empty() {
                    "UI V2 跨会话协同指令"
                } else {
                    arg3.trim()
                };
                store.remote_flags.status_notice =
                    Some(format!("已向 `{to_ak}` 发送跨 Agent 协同消息"));
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        "op:agent.comm",
                        "agent",
                        &from_ak,
                        "comm",
                        &format!(
                            "\"toAgentKey\":{},\"subject\":{},\"body\":{}",
                            q(to_ak),
                            q(subj),
                            q(body)
                        ),
                    );
                }
            }
        }
        ("agent", "add_ticket") => {
            let title = arg1.trim();
            let kind = normalize_ticket_kind(arg2);
            if !title.is_empty() {
                let ak = if store.active_agent_key.starts_with("global:")
                    && !store.active_project_id.is_empty()
                    && store.active_project_id != "global"
                {
                    store
                        .active_project()
                        .map(|p| p.explicit_agent_key.clone())
                        .unwrap_or_else(|| format!("{}:explicit", store.active_project_id))
                } else {
                    store.active_agent_key.clone()
                };
                if store.live_sync_enabled {
                    store.remote_flags.status_notice =
                        Some(format!("正在向守护进程提交 `{kind}` 工单：{title}..."));
                    push_op_json(
                        store,
                        "op:agent.add_ticket",
                        "agent",
                        &ak,
                        "add_ticket",
                        &format!(
                            "\"title\":{},\"ticket\":{},\"kind\":{}",
                            q(title),
                            q(title),
                            q(kind)
                        ),
                    );
                } else {
                    store.tickets.insert(
                        0,
                        TicketLedgerRow {
                            ticket_id: "NEW".to_string(),
                            title: title.to_string(),
                            status: "open".to_string(),
                            owner_agent_key: Some(ak),
                            task_id: None,
                            summary: format!("{kind} · 新建结构化工单"),
                        },
                    );
                    store.remote_flags.status_notice = Some(format!("已创建工单：{title}"));
                }
            }
        }
        ("ticket", "resolve") => {
            let note = if arg1.trim().is_empty() {
                "UI V2 确认完结"
            } else {
                arg1.trim()
            };
            for t in &mut store.tickets {
                if t.ticket_id == target_id {
                    t.status = "resolved".to_string();
                }
            }
            store.remote_flags.status_notice = Some(format!("工单 `{target_id}` 已完结"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:ticket.resolve:{target_id}"),
                    "ticket",
                    target_id,
                    "resolve",
                    &format!("\"resolution\":{}", q(note)),
                );
            }
        }
        ("ticket", "audit") => {
            store.remote_flags.status_notice =
                Some(format!("已对工单 `{target_id}` 发起独立审计"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:ticket.audit:{target_id}"),
                    "ticket",
                    target_id,
                    "audit",
                    "",
                );
            }
        }
        ("workspace", "create_project") => {
            let ws_id = if target_id.is_empty() {
                store
                    .workspaces
                    .first()
                    .map(|w| w.id.clone())
                    .unwrap_or_else(|| "global".to_string())
            } else {
                target_id.to_string()
            };
            let proj_name = arg1.trim();
            store.remote_flags.status_notice =
                Some(format!("正在工作区 `{ws_id}` 下新建项目 `{proj_name}`..."));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:workspace.create_project",
                    "workspace",
                    &ws_id,
                    "create_project",
                    &format!("\"name\":{}", q(proj_name)),
                );
            }
        }
        ("workspace", "delete") => {
            store.workspaces.retain(|w| w.id != target_id);
            store.remote_flags.status_notice =
                Some(format!("已从列表移除工作区 `{target_id}`（不删磁盘文件）"));
            if store.live_sync_enabled {
                let extra = if arg1 == "force" {
                    "\"force\":true"
                } else {
                    ""
                };
                push_op_json(
                    store,
                    "op:workspace.delete",
                    "workspace",
                    target_id,
                    "delete",
                    extra,
                );
            }
        }
        ("project", "pause") => {
            let paused = arg1 == "true" || arg1 == "1";
            if let Some(p) = store.projects.iter_mut().find(|p| p.id == target_id) {
                p.paused = paused;
            }
            store.remote_flags.status_notice = Some(format!(
                "项目 `{target_id}` 已{}",
                if paused { "暂停调度" } else { "恢复调度" }
            ));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:project.pause",
                    "project",
                    target_id,
                    "pause",
                    &format!("\"paused\":{}", if paused { "true" } else { "false" }),
                );
            }
        }
        ("bug", "create") => {
            let sev = if arg1.trim().is_empty() {
                "P1"
            } else {
                arg1.trim()
            };
            let title = arg2.trim();
            let kind = if arg3.trim().is_empty() {
                "bug"
            } else {
                arg3.trim()
            };
            if !title.is_empty() {
                let pid = if store.active_project_id.is_empty() {
                    "global".to_string()
                } else {
                    store.active_project_id.clone()
                };
                if store.live_sync_enabled {
                    store.remote_flags.status_notice =
                        Some(format!("正在登记新 {kind} ({sev})：{title}..."));
                    push_op_json(
                        store,
                        "op:bug.create",
                        "bug",
                        "new",
                        "create",
                        &format!(
                            "\"projectId\":{},\"severity\":{},\"kind\":{},\"title\":{}",
                            q(&pid),
                            q(sev),
                            q(kind),
                            q(title)
                        ),
                    );
                } else {
                    store.bugs.insert(
                        0,
                        BugLedgerItem {
                            id: "NEW".to_string(),
                            severity: sev.to_ascii_uppercase(),
                            title: title.to_string(),
                            source_note: format!("{kind} · open"),
                            dispatched: false,
                        },
                    );
                    store.remote_flags.status_notice =
                        Some(format!("已登记新 {kind} ({sev})：{title}"));
                }
            }
        }
        ("daemon", "permission_activate") => {
            let perm_id = if target_id.trim().is_empty() {
                arg1.trim()
            } else {
                target_id.trim()
            };
            if !perm_id.is_empty() {
                store.remote_flags.status_notice =
                    Some(format!("正在请求系统权限 `{perm_id}` 授权引导..."));
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        &format!("op:daemon.permission_activate:{perm_id}"),
                        "daemon",
                        perm_id,
                        "permission_activate",
                        &format!("\"id\":{}", q(perm_id)),
                    );
                }
            }
        }
        ("daemon", "restart") => {
            store.remote_flags.status_notice =
                Some("正在向守护进程发起无损冻结并自重启...".to_string());
            if store.live_sync_enabled {
                let tid = if target_id.trim().is_empty() {
                    "local"
                } else {
                    target_id.trim()
                };
                push_op_json(store, "op:daemon.restart", "daemon", tid, "restart", "");
            }
        }
        ("bug", "reopen") => {
            for b in &mut store.bugs {
                if b.id == target_id {
                    b.dispatched = false;
                }
            }
            store.remote_flags.status_notice = Some(format!("已重新打开缺陷 `{target_id}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:bug.reopen",
                    "bug",
                    target_id,
                    "reopen",
                    "\"reason\":\"reopened from UI V2\"",
                );
            }
        }
        ("patrol", "trigger") => {
            store.remote_flags.status_notice =
                Some(format!("已立即触发巡检任务 `{target_id}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:patrol.trigger",
                    "patrol",
                    target_id,
                    "trigger",
                    "",
                );
            }
        }
        ("memory", "reconcile_run") => {
            let pid = if store.active_project_id.is_empty() {
                "global".to_string()
            } else {
                store.active_project_id.clone()
            };
            store.remote_flags.status_notice =
                Some("已触发全局长期记忆对账与冲突归并任务".to_string());
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:memory.reconcile_run",
                    "memory",
                    &pid,
                    "reconcile_run",
                    &format!("\"projectId\":{}", q(&pid)),
                );
            }
        }
        ("design", "create") => {
            let title = arg1.trim();
            let goal = arg2.trim();
            if !goal.is_empty() {
                let pid = if store.active_project_id.is_empty() {
                    "global".to_string()
                } else {
                    store.active_project_id.clone()
                };
                store.remote_flags.status_notice =
                    Some("正在创建并启动多模型协同设计会话...".to_string());
                if store.live_sync_enabled {
                    let mut parts_json = String::from("[");
                    for idx in 0..3usize {
                        if idx > 0 {
                            parts_json.push(',');
                        }
                        let (prov_id, model_id) = if !store.provider_pool.is_empty() {
                            let p = &store.provider_pool[idx % store.provider_pool.len()];
                            let m = p
                                .models
                                .get(idx / store.provider_pool.len())
                                .or_else(|| p.models.first())
                                .map(String::as_str)
                                .unwrap_or(store.provider_model.active_model.as_str());
                            (p.id.as_str(), m)
                        } else {
                            (
                                store.provider_model.active_provider.as_str(),
                                store.provider_model.active_model.as_str(),
                            )
                        };
                        parts_json.push_str(&format!(
                            "{{\"id\":\"agent-{}\",\"name\":\"成员 {}\",\"providerId\":{},\"model\":{}}}",
                            idx + 1,
                            idx + 1,
                            q(prov_id),
                            q(model_id)
                        ));
                    }
                    parts_json.push(']');
                    let title_field = if title.is_empty() {
                        "null".to_string()
                    } else {
                        q(title)
                    };
                    push_op_json(
                        store,
                        "op:design.create",
                        "design",
                        "new",
                        "create",
                        &format!(
                            "\"projectId\":{},\"title\":{title_field},\"goal\":{},\"roundBudget\":6,\"autoStart\":true,\"participants\":{parts_json}",
                            q(&pid),
                            q(goal)
                        ),
                    );
                }
            }
        }
        ("design", "continue") | ("design", "interject") => {
            let text = arg1.trim();
            store.remote_flags.status_notice =
                Some(format!("已向设计群聊 `{target_id}` 注入指导并推进"));
            if store.live_sync_enabled {
                if op == "interject" && !text.is_empty() {
                    push_op_json(
                        store,
                        "op:design.interject",
                        "design",
                        target_id,
                        "interject",
                        &format!("\"content\":{}", q(text)),
                    );
                } else {
                    push_op_json(
                        store,
                        "op:design.continue",
                        "design",
                        target_id,
                        "continue",
                        &format!("\"extraRounds\":3,\"guidance\":{}", q(text)),
                    );
                }
            }
        }
        ("design", "stop") | ("design", "finalize") | ("design", "delete") => {
            store.remote_flags.status_notice =
                Some(format!("已对设计会话 `{target_id}` 执行 `{op}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:design.{op}"),
                    "design",
                    target_id,
                    op,
                    "",
                );
            }
        }
        ("design", "deliver_bug") => {
            let kind = if arg1.is_empty() { "feature" } else { arg1 };
            store.remote_flags.status_notice =
                Some(format!("已将定稿设计 `{target_id}` 转化为 `{kind}` 需求单"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:design.deliver_bug",
                    "design",
                    target_id,
                    "deliver_bug",
                    &format!("\"kind\":{}", q(kind)),
                );
            }
        }
        ("provider", "set_defaults") => {
            let pid = target_id.trim();
            let model = arg1.trim();
            if let Some(p) = store.provider_pool.iter().find(|x| x.id == pid) {
                store.provider_model.active_provider = p.label.clone();
                if !model.is_empty() {
                    store.provider_model.active_model = model.to_string();
                } else if let Some(m) = p.models.first() {
                    store.provider_model.active_model = m.clone();
                }
            } else if !pid.is_empty() {
                store.provider_model.active_provider = pid.to_string();
                if !model.is_empty() {
                    store.provider_model.active_model = model.to_string();
                }
            }
            let eff_m = if !model.is_empty() {
                model.to_string()
            } else if store.provider_model.active_model == "加载中..." {
                String::new()
            } else {
                store.provider_model.active_model.clone()
            };
            store.remote_flags.status_notice = if eff_m.is_empty() {
                Some(format!("已切换全局默认路由至 `{pid}`"))
            } else {
                Some(format!("已切换全局默认路由至 `{pid}` ({eff_m})"))
            };
            on_provider_defaults_changed(store, pid, &eff_m);
        }
        ("provider", "health_probe") => {
            store.remote_flags.status_notice =
                Some("已向守护进程发起全部 Provider 实时探活...".to_string());
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:provider.health_probe",
                    "provider",
                    "all",
                    "health_probe",
                    "",
                );
            }
        }
        ("qqbot", "pair_code") => {
            store.remote_flags.status_notice =
                Some("正在生成 QQ Bot 一次性绑定配对码...".to_string());
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:qqbot.pair_code",
                    "qqbot",
                    "global",
                    "pair_code",
                    "",
                );
            }
        }
        ("vault", "save") => {
            let dk = target_id.trim();
            let user = arg1.trim();
            let pw = arg2;
            let kind = if arg3.is_empty() { "login" } else { arg3 };
            if !dk.is_empty() && !pw.is_empty() {
                store.remote_flags.status_notice = Some(format!(
                    "已加密保存 `{dk}` 凭证至本机 0600 密码保险箱"
                ));
                if store.live_sync_enabled {
                    let mut extra = format!("\"label\":{}", q(dk));
                    if !user.is_empty() {
                        extra.push_str(&format!(",\"username\":{}", q(user)));
                    }
                    if kind == "sudo" || kind == "login" {
                        extra.push_str(&format!(",\"sudoPassword\":{}", q(pw)));
                    }
                    if kind == "ssh" || kind == "login" {
                        extra.push_str(&format!(",\"sshPassword\":{}", q(pw)));
                    }
                    push_op_json(store, "op:vault.save", "vault", dk, "save", &extra);
                }
            }
        }
        ("vault", "delete") => {
            store.vault_entries.retain(|v| v.device_key != target_id);
            store.remote_flags.status_notice =
                Some(format!("已从本机保险箱删除 `{target_id}` 凭证"));
            if store.live_sync_enabled {
                push_op_json(store, "op:vault.delete", "vault", target_id, "delete", "");
            }
        }
        ("browser", "open") => {
            let raw_url = arg1.trim();
            let target_url = if raw_url.is_empty() {
                "about:blank"
            } else {
                raw_url
            };
            let sid = if store.browser_state.session_id.is_empty() {
                "ui-v2-live".to_string()
            } else {
                store.browser_state.session_id.clone()
            };
            store.browser_state.session_id = sid.clone();
            store.browser_state.url = target_url.to_string();
            store.remote_flags.status_notice =
                Some(format!("正在浏览器视口会话 `{sid}` 打开 `{target_url}`..."));
            if store.live_sync_enabled {
                let dev = store.browser_state.device.clone();
                let body = format!(
                    "{{\"device\":{},\"requestId\":\"ui-v2-open\",\"sessionId\":{},\"op\":\"open\",\"url\":{}}}",
                    q(&dev),
                    q(&sid),
                    q(target_url)
                );
                push_post_raw(store, "browser_op", "api/browser/op", "browser.open", body);
            }
        }
        ("browser", "close") => {
            let sid = store.browser_state.session_id.clone();
            if !sid.is_empty() && store.live_sync_enabled {
                let dev = store.browser_state.device.clone();
                let body = format!(
                    "{{\"device\":{},\"requestId\":\"ui-v2-close\",\"sessionId\":{},\"op\":\"close\"}}",
                    q(&dev),
                    q(&sid)
                );
                push_post_raw(store, "browser_op", "api/browser/op", "browser.close", body);
            }
            store.browser_state.session_id.clear();
            store.browser_state.frame_data_url = None;
        }
        ("browser", "takeover") => {
            let is_human = store.browser_state.control_mode == "human_control";
            let action = if is_human {
                "release_to_agent"
            } else {
                "request_takeover"
            };
            store.browser_state.control_mode = if is_human {
                "agent_active".to_string()
            } else {
                "human_control".to_string()
            };
            if !store.browser_state.session_id.is_empty() && store.live_sync_enabled {
                let body = format!(
                    "{{\"device\":{},\"action\":{},\"sessionId\":{},\"streamTargetId\":\"\",\"leaseRevision\":{}}}",
                    q(&store.browser_state.device),
                    q(action),
                    q(&store.browser_state.session_id),
                    store.browser_state.lease_revision
                );
                push_post_raw(
                    store,
                    "browser_takeover",
                    "api/browser/takeover-intent",
                    "browser.takeover",
                    body,
                );
            }
        }
        ("browser", "frame") => {
            if store.live_sync_enabled {
                push_get_effect(store, "browser_nodes", "api/browser/nodes");
                queue_browser_frame_refresh(store);
            }
        }
        ("browser", "click")
            if store.browser_state.control_mode == "human_control"
                && !store.browser_state.session_id.is_empty()
                && store.live_sync_enabled =>
        {
            let x = arg1.parse::<u32>().unwrap_or(0);
            let y = arg2.parse::<u32>().unwrap_or(0);
            let body = format!(
                "{{\"device\":{},\"sessionId\":{},\"event\":{{\"kind\":\"click\",\"x\":{x},\"y\":{y},\"button\":\"left\",\"clickCount\":1}}}}",
                q(&store.browser_state.device),
                q(&store.browser_state.session_id)
            );
            push_post_raw(
                store,
                "browser_input",
                "api/browser/input",
                "browser.input",
                body,
            );
        }
        _ => {}
    }
}

pub fn on_endpoint_switched(store: &mut UiV2AppStore) {
    let next_url = store.conn.active_url.clone();
    let sw_cmd = BridgeCommand::SwitchEndpoint {
        base_url: next_url.clone(),
    };
    if is_bridge_command_supported(&store.bootstrap, &sw_cmd) {
        store.pending_bridge_commands.push(sw_cmd);
    }
    if store.live_sync_enabled {
        store.live_base_url = next_url;
        store.sse_stream_url = Some(build_sse_events_url(&store.live_base_url));
        queue_full_hydration(store);
    }
}

pub fn ingest_http_response(
    store: &mut UiV2AppStore,
    tag: &str,
    status_code: u16,
    content_type: &str,
    body: &str,
) {
    if let Some(issue) = classify_http_response_issue(status_code, Some(content_type), body) {
        store.auth_issue = Some(issue);
        store.conn.last_probe_ok = Some(false);
        return;
    }
    if status_code >= 400 {
        if tag == "put:safety_guard" {
            store.remote_flags.sandbox_fence_on = !store.remote_flags.sandbox_fence_on;
        }
        let detail = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| str_or(&v, "error", "message").map(str::to_string));
        store.remote_flags.status_notice = Some(match detail {
            Some(msg) => format!("远端接口 `{tag}` 返回 HTTP {status_code}：{msg}"),
            None => format!("远端接口 `{tag}` 返回异常状态码 HTTP {status_code}"),
        });
        return;
    }

    store.auth_issue = None;
    store.conn.last_probe_ok = Some(true);
    store.live_hydrating = false;

    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return;
    };

    if tag == "meta" {
        hydrate_meta(store, &val);
    } else if tag == "startup_gate" {
        hydrate_startup_gate(store, &val);
    } else if tag == "workspaces" {
        hydrate_workspaces(store, &val);
    } else if tag == "nodes" || tag == "nodes_metrics" {
        hydrate_nodes_and_metrics(store, &val);
    } else if tag == "runtime_status" || tag == "snapshot" || tag == "tasks" {
        hydrate_runtime_and_tasks(store, &val);
    } else if tag == "approvals" {
        hydrate_approvals_inbox(store, &val);
    } else if tag == "bugs" {
        hydrate_bugs_ledger(store, &val);
    } else if tag == "memory" {
        hydrate_pending_memories(store, &val);
    } else if tag == "memory_stored" {
        hydrate_stored_memories(store, &val);
    } else if tag == "ota_status" {
        hydrate_ota_status(store, &val);
    } else if tag == "safety_guard" {
        hydrate_safety_guard(store, &val);
    } else if tag == "put:safety_guard" {
        hydrate_safety_guard(store, &val);
        push_get_effect(store, "safety_guard", "api/safety-guard");
    } else if tag == "daemon_permissions" {
        hydrate_daemon_permissions(store, &val);
    } else if tag == "qqbot_status" {
        hydrate_qqbot_status(store, &val);
    } else if tag == "patrol_jobs" {
        hydrate_patrol_jobs(store, &val);
    } else if tag == "patrol_events" {
        hydrate_patrol_events(store, &val);
    } else if tag == "usage_stats" {
        hydrate_usage_stats(store, &val);
    } else if tag == "vault_list" {
        hydrate_vault_list(store, &val);
    } else if tag == "browser_nodes" {
        hydrate_browser_nodes(store, &val);
    } else if tag == "browser_frame" {
        hydrate_browser_frame(store, &val);
    } else if tag == "browser_op" || tag == "browser_takeover" || tag == "browser_input" {
        if let Some(cm) = val.get("controlMode").and_then(Value::as_str) {
            store.browser_state.control_mode = cm.to_string();
        }
        push_get_effect(store, "browser_nodes", "api/browser/nodes");
        queue_browser_frame_refresh(store);
    } else if tag == "chat_send" {
        hydrate_chat_send_ack(store, &val);
    } else if tag == "op:qqbot.pair_code" {
        if let Some(code) = str_or(&val, "pairCode", "code") {
            store.remote_flags.status_notice = Some(format!("QQ Bot 一次性配对码：{code}"));
        }
    } else if tag.starts_with("op:daemon.permission_activate") {
        push_get_effect(store, "daemon_permissions", "daemon/permissions");
        if let Some(msg) = str_or(&val, "guidance", "message") {
            store.remote_flags.status_notice = Some(msg.to_string());
        }
    } else if tag == "op:daemon.apply_update_restart" || tag == "op:daemon.restart" {
        push_get_effect(store, "ota_status", "api/daemon/update/status");
    } else if tag.starts_with("op:workspace.") || tag.starts_with("op:project.") {
        push_get_effect(store, "workspaces", "api/workspaces");
    } else if tag.starts_with("op:bug.") {
        push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
    } else if tag.starts_with("op:design.") {
        let pid = store.active_project_id.clone();
        if pid.is_empty() {
            push_get_effect(store, "design:global", "design/list");
        } else {
            let enc_pid = urlencode_component(&pid);
            push_get_effect(
                store,
                &format!("design:{pid}"),
                &format!("design/list?projectId={enc_pid}"),
            );
        }
    } else if tag.starts_with("op:vault.") {
        push_get_effect(store, "vault_list", "vault/list");
    } else if tag.starts_with("op:memory.") {
        push_get_effect(store, "memory", "api/memory/pending");
        push_get_effect(store, "memory_stored", "memory/stored");
    } else if tag.starts_with("op:patrol.") {
        push_get_effect(store, "patrol_jobs", "patrol/jobs");
        push_get_effect(store, "patrol_events", "api/patrol/events");
    } else if tag.starts_with("op:provider.") {
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
    } else if tag.starts_with("op:agent.")
        || tag.starts_with("op:ticket.")
        || tag.starts_with("op:task.")
        || tag.starts_with("op:approval_inbox.")
        || tag.starts_with("op:runtime.")
    {
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
        push_get_effect(store, "approvals", "api/approvals/inbox");
        push_get_effect(store, "startup_gate", "runtime/startup_gate");
        let ak = store.active_agent_key.clone();
        queue_session_hydration(store, &ak);
        if let Some(tid) = store.active_drill_task_id.clone() {
            on_task_drilled(store, &tid);
        }
    } else if let Some(agent_key) = tag.strip_prefix("chat_older:") {
        hydrate_chat_history(store, agent_key, &val, true);
    } else if let Some(agent_key) = tag.strip_prefix("chat:") {
        hydrate_chat_history(store, agent_key, &val, false);
    } else if let Some(agent_key) = tag.strip_prefix("agent_state:") {
        hydrate_agent_state(store, agent_key, &val);
    } else if let Some(agent_key) = tag.strip_prefix("debug_ctx:") {
        hydrate_debug_context(store, agent_key, &val);
    } else if let Some(agent_key) = tag.strip_prefix("chat_queue:") {
        hydrate_chat_queue(store, agent_key, &val);
    } else if let Some(task_id) = tag.strip_prefix("task_detail:") {
        hydrate_task_detail(store, task_id, &val);
    } else if let Some(_proj_id) = tag.strip_prefix("design:") {
        hydrate_design_list(store, &val);
    } else if let Some(raw_path) = tag.strip_prefix("fs_read:") {
        hydrate_fs_read(store, raw_path, &val);
    }
}

pub fn ingest_sse_event(
    store: &mut UiV2AppStore,
    event_name: &str,
    seq: Option<u64>,
    data_json: &str,
) {
    if !store.sse_store.admit_seq(seq) {
        return;
    }
    if let Ok(val) = serde_json::from_str::<Value>(data_json) {
        let mut inline_task_id: Option<String> = None;
        if let Some(task_val) = val
            .get("task")
            .or_else(|| val.get("data").and_then(|d| d.get("task")))
        {
            if let Some(snap) = project_task_snapshot_value(task_val) {
                inline_task_id = Some(snap.task_id.clone());
                store.live_tasks_hydrated = true;
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
                recompute_project_task_counts(store);
            }
        }
        let kind = val.get("kind").and_then(Value::as_str).unwrap_or(event_name);
        if kind == "vault.credential_required" {
            let dk = val
                .get("data")
                .and_then(|d| str_or(d, "deviceKey", "machineName"))
                .unwrap_or("远端机器");
            store.remote_flags.status_notice = Some(format!(
                "机器 `{dk}` 请求 sudo/SSH 凭证，请在右上角设置 → 权限与安全围栏 → 密码保险箱录入"
            ));
        }
        if !store.live_sync_enabled {
            return;
        }
        if event_name == "snapshot" {
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
            push_get_effect(store, "approvals", "api/approvals/inbox");
            let ak = store.active_agent_key.clone();
            let enc = urlencode_component(&ak);
            push_get_effect(
                store,
                &format!("chat:{ak}"),
                &format!("api/chat/history?agentKey={enc}&limit=60"),
            );
        } else if kind.starts_with("chat.") {
            let ev_ak = str_or(&val, "agentKey", "agent_key")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "agentKey", "agent_key")));
            let target_ak = match ev_ak {
                Some(ak) if ak == store.active_agent_key => Some(ak.to_string()),
                None => Some(store.active_agent_key.clone()),
                Some(_) => None,
            };
            if let Some(ak) = target_ak {
                let enc = urlencode_component(&ak);
                if kind.starts_with("chat.queue") {
                    push_get_effect(
                        store,
                        &format!("chat_queue:{ak}"),
                        &format!("chat/queue?agentKey={enc}"),
                    );
                } else {
                    push_get_effect(
                        store,
                        &format!("chat:{ak}"),
                        &format!("api/chat/history?agentKey={enc}&limit=60"),
                    );
                }
            }
        } else if kind.starts_with("task.") {
            if inline_task_id.is_none() {
                push_get_effect(
                    store,
                    "runtime_status",
                    "api/runtime/status?includeTasks=true&limit=150",
                );
            }
            if kind.contains("approval") {
                push_get_effect(store, "approvals", "api/approvals/inbox");
            }
            if let Some(drilled_tid) = store.active_drill_task_id.clone() {
                let ev_tid = inline_task_id
                    .as_deref()
                    .or_else(|| str_or(&val, "taskId", "task_id"))
                    .or_else(|| val.get("data").and_then(|d| str_or(d, "taskId", "task_id")));
                if ev_tid.is_none() || ev_tid == Some(drilled_tid.as_str()) {
                    on_task_drilled(store, &drilled_tid);
                }
            }
        } else if kind.starts_with("approval.") {
            push_get_effect(store, "approvals", "api/approvals/inbox");
        } else if kind.starts_with("bug.") {
            push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        } else if kind.starts_with("memory.") {
            push_get_effect(store, "memory", "api/memory/pending");
        } else if kind.starts_with("workspace.") || kind.starts_with("project.") {
            push_get_effect(store, "workspaces", "api/workspaces");
        } else if kind.starts_with("design.") {
            let pid = store.active_project_id.clone();
            if pid.is_empty() {
                push_get_effect(store, "design:global", "design/list");
            } else {
                let enc_pid = urlencode_component(&pid);
                push_get_effect(
                    store,
                    &format!("design:{pid}"),
                    &format!("design/list?projectId={enc_pid}"),
                );
            }
        } else if kind == "daemon.update_ready" || kind.starts_with("ota.") {
            push_get_effect(store, "ota_status", "api/daemon/update/status");
        }
    }
}

fn str_or<'a>(v: &'a Value, k1: &str, k2: &str) -> Option<&'a str> {
    v.get(k1)
        .or_else(|| v.get(k2))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_task_status_str(raw: &str) -> TaskStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "created" => TaskStatus::Created,
        "queued" => TaskStatus::Queued,
        "running" => TaskStatus::Running,
        "waiting" => TaskStatus::Waiting,
        "ready_for_review" | "readyforreview" => TaskStatus::ReadyForReview,
        "blocked" => TaskStatus::Blocked,
        "succeeded" => TaskStatus::Succeeded,
        "failed" => TaskStatus::Failed,
        "stopped" => TaskStatus::Stopped,
        _ => TaskStatus::Queued,
    }
}

fn parse_subagent_role_str(raw: &str) -> Option<SubagentRole> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "worker" => Some(SubagentRole::Worker),
        "reviewer" => Some(SubagentRole::Reviewer),
        "auditor" => Some(SubagentRole::Auditor),
        _ => None,
    }
}

fn project_task_snapshot_value(outer: &Value) -> Option<TaskSnapshot> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let task_id = str_or(v, "taskId", "task_id")?.to_string();
    let title = str_or(v, "title", "directive")
        .unwrap_or(&task_id)
        .to_string();
    let directive = str_or(v, "directive", "title")
        .unwrap_or(&title)
        .to_string();
    let status = str_or(outer, "treeEffectiveStatus", "status")
        .or_else(|| str_or(v, "status", "status"))
        .map(parse_task_status_str)
        .unwrap_or(TaskStatus::Queued);
    let subagent_role =
        str_or(v, "subagentRole", "subagent_role").and_then(parse_subagent_role_str);
    let owner_epoch = v
        .get("ownerEpoch")
        .or_else(|| v.get("owner_epoch"))
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let turn_count = v
        .get("turnCount")
        .or_else(|| v.get("turn_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let archived = v.get("archived").and_then(Value::as_bool).unwrap_or(false);
    let requires_manager_acceptance = v
        .get("requiresManagerAcceptance")
        .or_else(|| v.get("requires_manager_acceptance"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let waiting_question = str_or(v, "waitingQuestion", "waiting_question")
        .or_else(|| {
            v.get("pendingAsk")
                .or_else(|| v.get("pending_ask"))
                .and_then(|pa| pa.get("question"))
                .and_then(Value::as_str)
        })
        .map(str::to_string);

    let mut review_receipts = Vec::new();
    if let Some(arr) = v
        .get("reviewReceipts")
        .or_else(|| v.get("review_receipts"))
        .and_then(Value::as_array)
    {
        for r in arr {
            review_receipts.push(ReviewReceipt {
                receipt_id: str_or(r, "receiptId", "receipt_id")
                    .unwrap_or("rcpt")
                    .to_string(),
                review_ticket_id: str_or(r, "reviewTicketId", "review_ticket_id")
                    .map(str::to_string),
                reviewer_task_id: str_or(r, "reviewerTaskId", "reviewer_task_id")
                    .unwrap_or(&task_id)
                    .to_string(),
                reviewed_task_id: str_or(r, "reviewedTaskId", "reviewed_task_id")
                    .map(str::to_string),
                reviewed_delivery_version: None,
                reviewer_agent_key: str_or(r, "reviewerAgentKey", "reviewer_agent_key")
                    .unwrap_or("reviewer")
                    .to_string(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: str_or(r, "verdict", "verdict").unwrap_or("pass").to_string(),
                summary: str_or(r, "summary", "summary").unwrap_or("").to_string(),
                report_path: None,
                issued_at: str_or(r, "issuedAt", "issued_at").unwrap_or("").to_string(),
            });
        }
    }

    let project_id = str_or(outer, "attributedProjectId", "projectId")
        .or_else(|| str_or(v, "projectId", "project_id"))
        .map(str::to_string);
    let agent_key = str_or(outer, "attributedAgentKey", "agentKey")
        .or_else(|| str_or(v, "agentKey", "agent_key"))
        .map(str::to_string);

    Some(TaskSnapshot {
        task_id,
        title,
        directive,
        project_id,
        parent_task_id: str_or(v, "parentTaskId", "parent_task_id").map(str::to_string),
        ticket_id: str_or(v, "ticketId", "ticket_id").map(str::to_string),
        bug_ids: Vec::new(),
        canonical_dispatch_kind: None,
        delivery_outcome: None,
        delivery_version: 1,
        requires_manager_acceptance,
        accounted_delivery_sources: Vec::new(),
        consumed_delivery_ids: Vec::new(),
        creator_id: None,
        manager_id: None,
        leader_agent_key: None,
        current_owner: str_or(v, "currentOwner", "current_owner").map(str::to_string),
        proxy_agent: None,
        owner_epoch,
        stage: None,
        resume_checkpoint_id: None,
        participants: Vec::new(),
        progress_note: str_or(v, "progressNote", "progress_note").map(str::to_string),
        closed_by: None,
        closed_at: str_or(v, "closedAt", "closed_at").map(str::to_string),
        requires_creator_close: false,
        subagent_role,
        task_kind: None,
        task_category: TaskCategory::Standard,
        dispatch_purpose: None,
        provider_id: None,
        model_override: None,
        depends_on: Vec::new(),
        dependency_requirements: BTreeMap::new(),
        accepted_delivery_event_id: None,
        accepted_delivery_version: None,
        manager_rejection_reason: None,
        write_scope: Vec::new(),
        images: Vec::new(),
        agent_key,
        workspace_cwd: str_or(v, "workspaceCwd", "workspace_cwd").map(str::to_string),
        status,
        output: str_or(v, "output", "output").unwrap_or("").to_string(),
        turn_count,
        retry_count: 0,
        created_at: str_or(v, "createdAt", "created_at")
            .unwrap_or("")
            .to_string(),
        updated_at: str_or(v, "updatedAt", "updated_at")
            .unwrap_or("")
            .to_string(),
        checkpoint: None,
        checkpoints: Vec::new(),
        active_checkpoint_id: None,
        branch_epoch: 0,
        parent_branch_epoch: None,
        memory_scanned_at: None,
        memory_audit_source_task_ids: Vec::new(),
        error: None,
        waiting_question,
        executor_notice: None,
        pending_ask: None,
        pending_approval: None,
        archived,
        plan_steps: Vec::new(),
        review_receipts,
        approved_extra_paths: Vec::new(),
        last_input_is_human_origin: false,
        last_board_seq: None,
        wake_on_board: None,
        changed_files: Vec::new(),
        latest_verification: None,
        prose_updates: Vec::new(),
    })
}

struct TaskCountRow {
    project_id: Option<String>,
    agent_key: Option<String>,
    status: TaskStatus,
    archived: bool,
    has_waiting_question: bool,
}

fn recompute_project_task_counts(store: &mut UiV2AppStore) {
    let rows: Vec<TaskCountRow> = store
        .sse_store
        .tasks()
        .values()
        .map(|t| TaskCountRow {
            project_id: t.project_id.clone(),
            agent_key: t.agent_key.clone(),
            status: t.status,
            archived: t.archived,
            has_waiting_question: t.waiting_question.is_some(),
        })
        .collect();
    for proj in &mut store.projects {
        let mut running = 0u32;
        let mut alerts = 0u32;
        let prefix = format!("{}:", proj.id);
        for row in &rows {
            if row.archived {
                continue;
            }
            let matches_proj = row.project_id.as_deref() == Some(proj.id.as_str())
                || row
                    .agent_key
                    .as_deref()
                    .is_some_and(|k| k.starts_with(&prefix));
            if !matches_proj {
                continue;
            }
            if matches!(
                row.status,
                TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
            ) {
                running = running.saturating_add(1);
            }
            if matches!(
                row.status,
                TaskStatus::ReadyForReview | TaskStatus::Blocked | TaskStatus::Failed
            ) || row.has_waiting_question
            {
                alerts = alerts.saturating_add(1);
            }
        }
        for ap in &store.approval_items {
            if ap.project_id == proj.id || ap.project_id == proj.name {
                alerts = alerts.saturating_add(1);
            }
        }
        proj.running_count = running;
        proj.alert_count = alerts;
    }
}

fn hydrate_meta(store: &mut UiV2AppStore, val: &Value) {
    if let Some(ver) = str_or(val, "version", "daemonVersion") {
        store.remote_flags.active_daemon_version = ver.to_string();
    }
    if let Some(nid) = str_or(val, "nodeId", "selfNodeId") {
        if store.conn.connected_host_id == "local" || store.conn.connected_host_id.is_empty() {
            store.conn.connected_host_id = nid.to_string();
        }
        if store.conn.account_handle == "本机守护进程" {
            store.conn.account_handle = nid.to_string();
        }
    }
}

fn hydrate_startup_gate(store: &mut UiV2AppStore, val: &Value) {
    let gate = val.get("gate").unwrap_or(val);
    let paused = gate.get("paused").and_then(Value::as_bool).unwrap_or(false);
    if paused {
        let reason = str_or(gate, "reason", "message")
            .unwrap_or("检测到频繁重启风暴，守护进程已临时暂停自动推理，请确认是否继续推理。")
            .to_string();
        store.startup_gate_reason = Some(reason);
    } else {
        store.startup_gate_reason = None;
    }
}

fn parse_agent_entries(proj_id: &str, agents_val: Option<&Value>) -> Vec<AgentSessionEntry> {
    let mut out = Vec::new();
    let Some(arr) = agents_val.and_then(Value::as_array) else {
        return out;
    };
    for a in arr {
        let Some(key) = a.get("key").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        let role = a
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("explicit")
            .to_string();
        let name = a
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(key)
            .to_string();
        out.push(AgentSessionEntry {
            key: key.to_string(),
            role,
            name,
            project_id: proj_id.to_string(),
        });
    }
    out
}

fn hydrate_workspaces(store: &mut UiV2AppStore, val: &Value) {
    if let Some(gp_arr) = val.get("globalProjects").and_then(Value::as_array) {
        let mut global_agents = Vec::new();
        for gp in gp_arr {
            let gid = gp.get("id").and_then(Value::as_str).unwrap_or("global");
            let parsed = parse_agent_entries(gid, gp.get("agents"));
            for a in parsed {
                if a.role == "ceo" {
                    store.ceo_agent_key = a.key.clone();
                }
                global_agents.push(a);
            }
        }
        if !global_agents.is_empty() {
            store.global_agents = global_agents;
        }
    }

    let Some(ws_arr) = val.get("workspaces").and_then(Value::as_array) else {
        return;
    };
    let mut next_workspaces = Vec::new();
    let mut next_projects = Vec::new();
    for ws in ws_arr {
        let ws_id = ws
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("ws")
            .to_string();
        let ws_name = ws
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Workspace")
            .to_string();
        let host_id = ws
            .get("machineId")
            .or_else(|| ws.get("machineName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("local")
            .to_string();
        let ws_cwd = ws.get("cwd").and_then(Value::as_str).unwrap_or("");
        next_workspaces.push(WorkspaceEntryRow {
            id: ws_id,
            name: ws_name.clone(),
            cwd: ws_cwd.to_string(),
        });
        if let Some(projs) = ws.get("projects").and_then(Value::as_array) {
            for p in projs {
                let id = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() {
                    continue;
                }
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&ws_name)
                    .to_string();
                let cwd = p
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(ws_cwd)
                    .to_string();
                let paused = p.get("paused").and_then(Value::as_bool).unwrap_or(false);
                let mut agents = parse_agent_entries(id, p.get("agents"));
                let explicit_agent_key = agents
                    .iter()
                    .find(|a| a.role == "explicit")
                    .map(|a| a.key.clone())
                    .unwrap_or_else(|| format!("{id}:explicit"));
                if agents.is_empty() {
                    agents.push(AgentSessionEntry {
                        key: explicit_agent_key.clone(),
                        role: "explicit".to_string(),
                        name: "交互主 Agent".to_string(),
                        project_id: id.to_string(),
                    });
                }
                let is_local = host_id == "local" || host_id == store.conn.connected_host_id;
                next_projects.push(WorkspaceProjectEntry {
                    id: id.to_string(),
                    name,
                    workspace_group: ws_name.clone(),
                    host_id: host_id.clone(),
                    cwd,
                    pinned: is_local,
                    paused,
                    running_count: 0,
                    alert_count: 0,
                    explicit_agent_key,
                    agents,
                });
            }
        }
    }

    store.workspaces = next_workspaces;
    store.projects = next_projects;
    if !store.projects.is_empty()
        && !store
            .projects
            .iter()
            .any(|p| p.id == store.active_project_id)
    {
        store.active_project_id = store.projects[0].id.clone();
    }
    recompute_project_task_counts(store);
}

fn hydrate_nodes_and_metrics(store: &mut UiV2AppStore, val: &Value) {
    let Some(nodes_arr) = val.get("nodes").and_then(Value::as_array) else {
        return;
    };
    let mut hosts = Vec::new();
    let mut metric_rows = Vec::new();

    for n in nodes_arr {
        let node_id = n
            .get("nodeId")
            .and_then(Value::as_str)
            .unwrap_or("local")
            .trim();
        if node_id.is_empty() {
            continue;
        }
        let is_self = n.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
        let role = n
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or(if is_self { "active_ceo" } else { "node" });
        let name = n
            .get("nickname")
            .or_else(|| n.get("machineName"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(node_id)
            .to_string();
        let ep = n
            .get("endpointUrl")
            .and_then(Value::as_str)
            .unwrap_or("127.0.0.1:10086");
        let host_only = ep
            .split("://")
            .nth(1)
            .unwrap_or(ep)
            .split(':')
            .next()
            .unwrap_or("127.0.0.1")
            .to_string();
        let online = n.get("online").and_then(Value::as_bool).unwrap_or(true);

        if is_self {
            if let Some(pm_en) = n
                .get("powerMode")
                .and_then(|pm| pm.get("enabled"))
                .and_then(Value::as_bool)
            {
                store.remote_flags.low_power_mode = pm_en;
            }
            store.conn.connected_host_id = node_id.to_string();
            if store.conn.account_handle == "本机守护进程" || store.conn.account_handle == "local"
            {
                store.conn.account_handle = name.clone();
            }
        }

        let cpu_mem_label = if let Some(m) = n.get("metrics") {
            let cpu_pct = m
                .get("cpuUsagePct")
                .or_else(|| m.get("cpuPercent"))
                .and_then(value_as_u64_rounded);
            let cores = m.get("cpuCores").and_then(Value::as_u64).unwrap_or(0);
            let mem_used = m
                .get("memory")
                .and_then(|mm| mm.get("usedBytes"))
                .or_else(|| m.get("memoryUsedBytes"))
                .and_then(Value::as_u64);
            let mem_total = m
                .get("memory")
                .and_then(|mm| mm.get("totalBytes"))
                .or_else(|| m.get("memoryTotalBytes"))
                .and_then(Value::as_u64);

            let cpu_part = match cpu_pct {
                Some(pct) => format!("CPU {pct}%"),
                None if cores > 0 => format!("{cores} 核"),
                None => "CPU 在线".to_string(),
            };
            match (mem_used, mem_total) {
                (Some(u), Some(t)) if t > 0 => {
                    format!(
                        "{cpu_part} · {} / {} GB",
                        fmt_bytes_gb_int(u),
                        fmt_bytes_gb_int(t)
                    )
                }
                _ => cpu_part,
            }
        } else if online {
            "在线就绪".to_string()
        } else {
            "离线".to_string()
        };

        let pwr_on = n
            .get("powerMode")
            .and_then(|pm| pm.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let status_label = if !online {
            "离线".to_string()
        } else if pwr_on {
            "低功耗节流".to_string()
        } else {
            "正常".to_string()
        };

        metric_rows.push(NodeMetricRow {
            host_id: node_id.to_string(),
            display_name: name.clone(),
            role_label: role.to_string(),
            cpu_mem_label,
            status_label,
            online,
        });

        hosts.push(DiscoveredHostNode {
            host_id: node_id.to_string(),
            display_name: name,
            lease_role_label: role.to_string(),
            tailscale_host: host_only.clone(),
            lan_host: host_only,
            online,
        });
    }

    store.hosts = hosts;
    store.node_metrics = metric_rows;
}

fn hydrate_runtime_and_tasks(store: &mut UiV2AppStore, val: &Value) {
    if let Some(win) = val.get("contextWindowTokens").and_then(Value::as_u64) {
        store.provider_model.context_limit_tokens = u32::try_from(win).unwrap_or(262_144);
    }
    if let Some(bm) = val.get("busyInputMode").and_then(Value::as_str) {
        store.busy_input_mode = bm.to_string();
    }
    if let Some(paused) = val
        .get("pauseState")
        .and_then(|ps| ps.get("paused").or_else(|| ps.get("globalPaused")))
        .and_then(Value::as_bool)
    {
        store.remote_flags.global_paused = paused;
    }

    let def_prov = val
        .get("defaultProvider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let def_model = val
        .get("defaultModel")
        .and_then(Value::as_str)
        .unwrap_or("");

    if let Some(provs) = val.get("providers").and_then(Value::as_array) {
        let mut pool = Vec::new();
        for p in provs {
            let id = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
            if id.is_empty() {
                continue;
            }
            let label = p
                .get("label")
                .or_else(|| p.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(id)
                .to_string();
            let mut models = Vec::new();
            if let Some(m) = p.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                models.push(m.to_string());
            }
            if let Some(marr) = p.get("models").and_then(Value::as_array) {
                for mv in marr {
                    if let Some(ms) = mv
                        .as_str()
                        .or_else(|| mv.get("id").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !models.iter().any(|x| x == ms) {
                            models.push(ms.to_string());
                        }
                    }
                }
            }
            let authorized = p
                .get("authorized")
                .or_else(|| p.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let kind = p.get("kind").and_then(Value::as_str).unwrap_or("api");
            let quota_note = if authorized {
                format!("{kind} · 在线可用")
            } else {
                format!("{kind} · 待授权")
            };
            if id == def_prov || store.provider_model.active_provider == "自动路由" {
                store.provider_model.active_provider = label.clone();
                if let Some(first_m) = models.first() {
                    store.provider_model.active_model = first_m.clone();
                } else if !def_model.is_empty() {
                    store.provider_model.active_model = def_model.to_string();
                }
                store.provider_model.quota_summary = quota_note.clone();
                store.provider_model.quota_healthy = authorized;
            }
            pool.push(ProviderPoolOption {
                id: id.to_string(),
                label,
                models,
                healthy: authorized,
                quota_note,
            });
        }
        if !pool.is_empty() {
            store.provider_pool = pool;
        }
    }
    if !def_model.is_empty() && store.provider_model.active_model == "加载中..." {
        store.provider_model.active_model = def_model.to_string();
    }
    if !def_prov.is_empty() && store.provider_model.active_provider == "自动路由" {
        store.provider_model.active_provider = def_prov.to_string();
        store.provider_model.quota_summary = "守护进程默认路由已连接".to_string();
    }

    if let Some(pjobs) = val.get("patrolJobs").and_then(Value::as_array) {
        hydrate_patrol_array(store, pjobs);
    }

    let arr_opt = val
        .get("tasks")
        .or_else(|| val.get("activeTasks"))
        .and_then(Value::as_array);
    let Some(arr) = arr_opt else {
        return;
    };
    let seq = val.get("tasksVersion").and_then(Value::as_u64);
    let mut parsed = Vec::new();
    for item in arr {
        if let Some(snap) = project_task_snapshot_value(item) {
            parsed.push(snap);
        }
    }
    store.live_tasks_hydrated = true;
    store.sse_store.replace_all_tasks(seq, parsed);
    recompute_project_task_counts(store);
}

fn hydrate_patrol_array(store: &mut UiV2AppStore, pjobs: &[Value]) {
    let mut rows = Vec::new();
    for j in pjobs {
        let jid = str_or(j, "jobId", "id").map(str::to_string);
        let name = str_or(j, "name", "id").unwrap_or("定时巡检");
        let status = str_or(j, "status", "lastOutcome").unwrap_or("active");
        let interval = j
            .get("intervalSecs")
            .and_then(Value::as_u64)
            .map(|s| format!("{s}s"))
            .unwrap_or_else(|| "周期".to_string());
        let healthy = status != "failed" && status != "error";
        rows.push(PatrolStatusRow {
            job_id: jid,
            title: format!("{name} ({interval})"),
            subtitle: status.to_string(),
            dot: if healthy {
                DotSemantic::Normal
            } else {
                DotSemantic::Abnormal
            },
        });
    }
    store.patrol_items = rows;
}

fn hydrate_patrol_jobs(store: &mut UiV2AppStore, val: &Value) {
    if let Some(arr) = val
        .get("jobs")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
    {
        hydrate_patrol_array(store, arr);
    }
}

fn hydrate_approvals_inbox(store: &mut UiV2AppStore, val: &Value) {
    let mut items = Vec::new();
    if let Some(tickets) = val.get("tickets").and_then(Value::as_array) {
        for tkt in tickets {
            let ticket_id = tkt
                .get("ticketKey")
                .and_then(Value::as_str)
                .unwrap_or("TKT")
                .to_string();
            let proj_name = tkt
                .get("projectName")
                .or_else(|| tkt.get("projectId"))
                .and_then(Value::as_str)
                .unwrap_or("global")
                .to_string();
            if let Some(sub_items) = tkt.get("items").and_then(Value::as_array) {
                for it in sub_items {
                    let task_id = it.get("taskId").and_then(Value::as_str).unwrap_or("").trim();
                    if task_id.is_empty() {
                        continue;
                    }
                    let kind_lbl = it
                        .get("kindLabel")
                        .and_then(Value::as_str)
                        .unwrap_or("待审批");
                    let title = it
                        .get("reason")
                        .or_else(|| it.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or(task_id)
                        .to_string();
                    let hint = it
                        .get("requestedByLabel")
                        .and_then(Value::as_str)
                        .unwrap_or("待人工裁决")
                        .to_string();
                    items.push(ApprovalInboxItem {
                        id: task_id.to_string(),
                        ticket_id: ticket_id.clone(),
                        project_id: proj_name.clone(),
                        kind_tag: format!("[{kind_lbl}]"),
                        title,
                        reviewer_hint: hint,
                    });
                }
            }
        }
    }
    store.approval_selection.clear();
    for it in &items {
        store.approval_selection.toggle(&it.id);
    }
    store.approval_items = items;
    recompute_project_task_counts(store);
}

fn hydrate_bugs_ledger(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("bugs").and_then(Value::as_array) else {
        return;
    };
    let mut bugs = Vec::new();
    for b in arr {
        let id = b
            .get("bugId")
            .or_else(|| b.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if id.is_empty() {
            continue;
        }
        let sev = b
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("P2")
            .to_ascii_uppercase();
        let title = b.get("title").and_then(Value::as_str).unwrap_or(id).to_string();
        let status = b.get("status").and_then(Value::as_str).unwrap_or("open");
        let source = b.get("source").and_then(Value::as_str).unwrap_or("ledger");
        bugs.push(BugLedgerItem {
            id: id.to_string(),
            severity: sev,
            title,
            source_note: format!("{source} · {status}"),
            dispatched: status != "open" && status != "reopened",
        });
    }
    store.bugs = bugs;
}

fn hydrate_pending_memories(store: &mut UiV2AppStore, val: &Value) {
    let arr_opt = val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| val.as_array());
    let Some(arr) = arr_opt else {
        return;
    };
    let mut mems = Vec::new();
    for m in arr {
        let id = m.get("id").and_then(Value::as_str).unwrap_or("").trim();
        if id.is_empty() {
            continue;
        }
        let scope = m.get("scope").and_then(Value::as_str).unwrap_or("memory");
        let title = m.get("title").and_then(Value::as_str).unwrap_or(id).to_string();
        let verdict = m
            .get("reviewAdvice")
            .and_then(|r| r.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("待人工确认晋升")
            .to_string();
        mems.push(MemoryReviewItem {
            id: id.to_string(),
            scope_tag: format!("[{scope}]"),
            title,
            reviewer_verdict: verdict,
            dot: DotSemantic::Normal,
        });
    }
    store.memory_selection.clear();
    store.memory_candidates = mems;
}

fn hydrate_stored_memories(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut out = Vec::new();
    for m in arr.iter().take(25) {
        let id = str_or(m, "id", "memoryId").unwrap_or("mem");
        let scope = str_or(m, "scope", "category").unwrap_or("global");
        let title = str_or(m, "title", "content").unwrap_or(id);
        out.push((
            id.to_string(),
            scope.to_string(),
            title.chars().take(120).collect(),
        ));
    }
    store.stored_memories = out;
}

fn hydrate_usage_stats(store: &mut UiV2AppStore, val: &Value) {
    let Some(s) = val.get("summary") else {
        return;
    };
    let total_tok = s
        .get("totalTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let in_tok = s
        .get("inputTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let out_tok = s
        .get("outputTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let calls = s.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
    let avg_lat = s
        .get("avgLatencyMs")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let hit_pct = s
        .get("cacheHitRate")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let errs = s
        .get("errorCalls")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);

    let mut by_model_rows = Vec::new();
    if let Some(marr) = val.get("byModel").and_then(Value::as_array) {
        for r in marr.iter().take(8) {
            let model = str_or(r, "model", "providerId").unwrap_or("model");
            let m_tok = r
                .get("totalTokens")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let m_calls = r.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
            let m_hit = r
                .get("cacheHitRate")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            by_model_rows.push(vec![
                model.to_string(),
                format!("{m_calls} 次"),
                fmt_compact_num(m_tok),
                format!("缓存 {m_hit}%"),
            ]);
        }
    }

    store.usage_kpis = Some(UsageStatsSummary {
        total_tokens_label: format!(
            "{} (入 {} / 出 {})",
            fmt_compact_num(total_tok),
            fmt_compact_num(in_tok),
            fmt_compact_num(out_tok)
        ),
        calls_label: format!("{calls} 次 · 均延 {avg_lat}ms"),
        cache_hit_label: format!("{hit_pct}%"),
        errors_label: format!("{errs} 次"),
        by_model_rows,
    });
}

fn hydrate_vault_list(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("entries").and_then(Value::as_array) else {
        return;
    };
    let mut rows = Vec::new();
    for e in arr {
        let Some(dk) = str_or(e, "deviceKey", "id") else {
            continue;
        };
        let label = str_or(e, "label", "deviceKey").unwrap_or(dk).to_string();
        let user = str_or(e, "username", "user").unwrap_or("未填账号");
        let has_sudo = e
            .get("hasSudoPassword")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_ssh = e
            .get("hasSshPassword")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let kind_tag = match (has_sudo, has_ssh) {
            (true, true) => "sudo + SSH",
            (true, false) => "sudo",
            (false, true) => "SSH",
            (false, false) => "已登记",
        };
        rows.push(VaultEntryRow {
            device_key: dk.to_string(),
            label,
            badges: format!("账号: {user} · {kind_tag}"),
        });
    }
    store.vault_entries = rows;
}

fn hydrate_browser_nodes(store: &mut UiV2AppStore, val: &Value) {
    if let Some(loc) = str_or(val, "localDeviceId", "device") {
        if store.browser_state.device == "local" || store.browser_state.device.is_empty() {
            store.browser_state.device = loc.to_string();
        }
    }
    let mut node_ids = Vec::new();
    if let Some(arr) = val.get("nodes").and_then(Value::as_array) {
        for n in arr {
            if let Some(did) = str_or(n, "deviceId", "id") {
                node_ids.push(did.to_string());
            }
        }
    }
    store.browser_state.nodes = node_ids;
    if store.browser_state.session_id.is_empty() {
        if let Some(sarr) = val.get("localSessions").and_then(Value::as_array) {
            if let Some(first) = sarr.first() {
                if let Some(sid) = str_or(first, "sessionId", "id") {
                    store.browser_state.session_id = sid.to_string();
                    if let Some(cm) = str_or(first, "controlMode", "mode") {
                        store.browser_state.control_mode = cm.to_string();
                    }
                    queue_browser_frame_refresh(store);
                }
            }
        }
    }
}

fn hydrate_browser_frame(store: &mut UiV2AppStore, val: &Value) {
    if let Some(cm) = str_or(val, "controlMode", "mode") {
        store.browser_state.control_mode = cm.to_string();
    }
    if let Some(rev) = val.get("leaseRevision").and_then(Value::as_u64) {
        store.browser_state.lease_revision = rev;
    }
    if let Some(u) = str_or(val, "url", "currentUrl") {
        store.browser_state.url = u.to_string();
    }
    if let Some(w) = val
        .get("width")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    {
        store.browser_state.width = w.max(1);
    }
    if let Some(h) = val
        .get("height")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    {
        store.browser_state.height = h.max(1);
    }
    if let Some(b64) = str_or(val, "dataBase64", "data") {
        let mime = str_or(val, "mimeType", "mime").unwrap_or("image/jpeg");
        store.browser_state.frame_data_url = Some(format!("data:{mime};base64,{b64}"));
    }
}

fn hydrate_ota_status(store: &mut UiV2AppStore, val: &Value) {
    if let Some(cur) = str_or(val, "currentVersion", "version") {
        store.remote_flags.active_daemon_version = cur.to_string();
    }
    let ready = val
        .get("pendingUpdateReady")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if ready {
        store.remote_flags.ota_staged_version = val
            .get("pendingRelease")
            .and_then(|pr| str_or(pr, "version", "releaseId"))
            .map(str::to_string);
        store.remote_flags.ota_staged_release_id = val
            .get("pendingRelease")
            .and_then(|pr| str_or(pr, "releaseId", "version"))
            .map(str::to_string);
    } else {
        store.remote_flags.ota_staged_version = None;
        store.remote_flags.ota_staged_release_id = None;
    }
    if let Some(lkg) = str_or(val, "lkgVersion", "previousVersion") {
        store.remote_flags.lkg_backup_version = lkg.to_string();
    }
}

fn hydrate_safety_guard(store: &mut UiV2AppStore, val: &Value) {
    let cfg = val.get("config").unwrap_or(val);
    if cfg.is_object() {
        store.safety_guard_raw_config = Some(cfg.clone());
        if let Some(en) = cfg
            .get("enabled")
            .or_else(|| cfg.get("enforceWorkspaceWriteFence"))
            .and_then(Value::as_bool)
        {
            store.remote_flags.sandbox_fence_on = en;
        }
    }
}

fn hydrate_daemon_permissions(store: &mut UiV2AppStore, val: &Value) {
    store.daemon_permissions_any_needs_restart = val
        .get("anyNeedsRestart")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(arr) = val.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut rows = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = str_or(item, "id", "key") else {
            continue;
        };
        let name = str_or(item, "name", "title").unwrap_or(id).to_string();
        let status = str_or(item, "status", "state")
            .unwrap_or("unknown")
            .to_string();
        let required = item
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let needs_restart = item
            .get("needsRestart")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let can_activate = item
            .get("canActivate")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reason = str_or(item, "reason", "guidance")
            .unwrap_or("")
            .to_string();
        rows.push(DaemonPermissionRow {
            id: id.to_string(),
            name,
            status,
            required,
            needs_restart,
            can_activate,
            reason,
        });
    }
    store.daemon_permissions = rows;
}

fn hydrate_qqbot_status(store: &mut UiV2AppStore, val: &Value) {
    if let Some(running) = val
        .get("running")
        .or_else(|| val.get("connected"))
        .or_else(|| val.get("enabled"))
        .and_then(Value::as_bool)
    {
        store.remote_flags.qq_gateway_on = running;
    }
}

fn hydrate_patrol_events(store: &mut UiV2AppStore, val: &Value) {
    let Some(events) = val.get("events").and_then(Value::as_array) else {
        return;
    };
    if store.patrol_items.is_empty() && !events.is_empty() {
        let mut rows = Vec::new();
        for ev in events.iter().take(12) {
            let src = str_or(ev, "sourceId", "kind").unwrap_or("patrol");
            let summary = str_or(ev, "summary", "title").unwrap_or("巡检事件");
            rows.push(PatrolStatusRow {
                job_id: None,
                title: format!("[{src}] {summary}"),
                subtitle: str_or(ev, "createdAt", "ts").unwrap_or("").to_string(),
                dot: DotSemantic::Normal,
            });
        }
        store.patrol_items = rows;
    }
}

fn hydrate_agent_state(store: &mut UiV2AppStore, _agent_key: &str, val: &Value) {
    if let Some(cb) = val.get("contextBudget") {
        apply_context_budget_value(store, cb);
    }
    if let Some(sb) = val.get("sandboxMode").and_then(Value::as_str) {
        store.agent_sandbox_mode = sb.to_string();
    }
    if let Some(paths) = val
        .get("effectiveAllowedPaths")
        .or_else(|| val.get("allowedPaths"))
        .and_then(Value::as_array)
    {
        let list: Vec<String> = paths
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if let Some(first) = list.first() {
            store.agent_primary_path = first.clone();
        }
        store.allowed_paths = list;
    }
    if let Some(tarr) = val.get("tickets").and_then(Value::as_array) {
        let mut tickets = Vec::new();
        for t in tarr.iter().take(30) {
            let id = str_or(t, "ticketId", "id").unwrap_or("TKT");
            let title = str_or(t, "title", "goal").unwrap_or(id);
            let status = str_or(t, "status", "stage").unwrap_or("open");
            let owner = str_or(t, "currentOwner", "agentKey").map(str::to_string);
            let tid = str_or(t, "taskId", "rootTaskId").map(str::to_string);
            let summary = str_or(t, "summary", "resolutionNote")
                .unwrap_or(status)
                .to_string();
            tickets.push(TicketLedgerRow {
                ticket_id: id.to_string(),
                title: title.to_string(),
                status: status.to_string(),
                owner_agent_key: owner,
                task_id: tid,
                summary,
            });
        }
        store.tickets = tickets;
    }
    if let Some(tasks_arr) = val.get("tasks").and_then(Value::as_array) {
        for t in tasks_arr {
            if let Some(snap) = project_task_snapshot_value(t) {
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
            }
        }
        recompute_project_task_counts(store);
    }
}

fn hydrate_debug_context(store: &mut UiV2AppStore, _agent_key: &str, val: &Value) {
    let view = val.get("view").unwrap_or(val);
    if let Some(cb) = view.get("contextBudget") {
        apply_context_budget_value(store, cb);
    }
    let mut layers_out = Vec::new();
    if let Some(tl_arr) = val
        .get("activeRequest")
        .and_then(|ar| ar.get("data"))
        .and_then(|d| d.get("layers").or_else(|| d.get("taskLayers")))
        .or_else(|| view.get("taskLayers"))
        .and_then(Value::as_array)
    {
        for (idx, l) in tl_arr.iter().enumerate() {
            let name = str_or(l, "label", "name").unwrap_or("上下文分层");
            let tok = l
                .get("tokens")
                .or_else(|| l.get("estimatedTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            layers_out.push((format!("L{} · {name}", idx + 1), fmt_tenths_k(tok)));
        }
    }
    store.context_layers = layers_out;

    let mut ckpts = Vec::new();
    if let Some(arr) = view.get("checkpoints").and_then(Value::as_array) {
        for (idx, c) in arr.iter().rev().enumerate() {
            let cid = str_or(c, "checkpointId", "id").unwrap_or("ckpt");
            let summary = str_or(c, "summary", "outcome").unwrap_or("阶段存档");
            let detail = str_or(c, "detail", "createdAt").unwrap_or("");
            let turn = c.get("turnCount").and_then(Value::as_u64).unwrap_or(0);
            ckpts.push(CheckpointNodeEntry {
                ckpt_id: cid.to_string(),
                layer_label: format!("L{} · Turn #{turn} ({cid})", arr.len().saturating_sub(idx)),
                summary: summary.to_string(),
                detail: detail.chars().take(180).collect(),
                abandoned_branch: false,
                lesson_note: None,
            });
        }
    }
    if let Some(ab_arr) = view.get("abandonedBranches").and_then(Value::as_array) {
        for ab in ab_arr.iter().take(4) {
            let cid = str_or(ab, "checkpointId", "id").unwrap_or("abandoned");
            let summary = str_or(ab, "summary", "reason").unwrap_or("已废弃分支");
            let lesson = str_or(ab, "lesson", "failureReason").map(str::to_string);
            ckpts.push(CheckpointNodeEntry {
                ckpt_id: cid.to_string(),
                layer_label: format!("废弃分支 · {cid}"),
                summary: summary.to_string(),
                detail: "失败路径教训已留存，防止重复踩坑".to_string(),
                abandoned_branch: true,
                lesson_note: lesson,
            });
        }
    }
    store.checkpoints = ckpts;
}

fn apply_context_budget_value(store: &mut UiV2AppStore, cb: &Value) {
    if let Some(used) = cb.get("usedTokens").and_then(Value::as_u64) {
        store.provider_model.context_used_tokens = u32::try_from(used).unwrap_or(u32::MAX);
    }
    if let Some(win) = cb.get("windowTokens").and_then(Value::as_u64) {
        store.provider_model.context_limit_tokens = u32::try_from(win).unwrap_or(262_144);
    }
    let sys_k = fmt_tenths_k(cb.get("systemPromptTokens").and_then(Value::as_u64).unwrap_or(0));
    let tools_k = fmt_tenths_k(cb.get("toolsTokens").and_then(Value::as_u64).unwrap_or(0));
    let ckpt_k = fmt_tenths_k(
        cb.get("checkpointsTotalTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    );
    let live_k = fmt_tenths_k(cb.get("liveTurnTokens").and_then(Value::as_u64).unwrap_or(0));
    store.provider_model.context_layer_summary =
        format!("系统 {sys_k} · 工具 {tools_k} · Checkpoints {ckpt_k} · 当前轮 {live_k}");
}

fn hydrate_chat_queue(store: &mut UiV2AppStore, agent_key: &str, val: &Value) {
    if agent_key != store.active_agent_key {
        return;
    }
    let mut queued = Vec::new();
    if let Some(items) = val.get("items").and_then(Value::as_array) {
        for it in items {
            if let Some(txt) = it
                .get("input")
                .or_else(|| it.get("text"))
                .and_then(Value::as_str)
                .or_else(|| it.as_str())
            {
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    queued.push(trimmed.to_string());
                }
            }
        }
    }
    store.queued_prompts = queued;
}

fn hydrate_task_detail(store: &mut UiV2AppStore, task_id: &str, val: &Value) {
    let task_val = val.get("task").unwrap_or(val);
    let snap_val = task_val.get("snapshot").unwrap_or(task_val);
    if let Some(snap) = project_task_snapshot_value(task_val) {
        let _merged = store.sse_store.upsert_task_snapshot(None, snap);
    }

    let title = str_or(snap_val, "title", "directive")
        .unwrap_or(task_id)
        .to_string();
    let directive = str_or(snap_val, "directive", "title")
        .unwrap_or(&title)
        .to_string();
    let status_label = str_or(snap_val, "status", "status")
        .unwrap_or("queued")
        .to_string();
    let agent_key = str_or(task_val, "attributedAgentKey", "agentKey")
        .or_else(|| str_or(snap_val, "agentKey", "currentOwner"))
        .map(str::to_string);
    let project_id = str_or(task_val, "attributedProjectId", "projectId")
        .or_else(|| str_or(snap_val, "projectId", "project_id"))
        .map(str::to_string);
    let workspace_cwd = str_or(snap_val, "workspaceCwd", "workspace_cwd").map(str::to_string);
    let mut output_markdown = str_or(snap_val, "output", "output")
        .unwrap_or("")
        .to_string();
    let error_text = str_or(snap_val, "error", "error")
        .map(str::to_string)
        .or_else(|| {
            snap_val
                .get("error")
                .and_then(|e| str_or(e, "message", "summary"))
                .map(str::to_string)
        });
    let waiting_question =
        str_or(snap_val, "waitingQuestion", "waiting_question").map(str::to_string);
    let archived = snap_val
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pending_approval = snap_val
        .get("pendingApproval")
        .or_else(|| snap_val.get("pending_approval"))
        .is_some_and(|v| !v.is_null());

    let mut changed_files = Vec::new();
    if let Some(cf) = snap_val.get("changedFiles").and_then(Value::as_array) {
        for f in cf {
            if let Some(p) = f
                .as_str()
                .or_else(|| f.get("path").and_then(Value::as_str))
            {
                changed_files.push(p.to_string());
            }
        }
    }

    let mut plan_steps = Vec::new();
    if let Some(ps) = snap_val.get("planSteps").and_then(Value::as_array) {
        for step in ps {
            let st = str_or(step, "status", "state").unwrap_or("pending");
            let txt = str_or(step, "step", "title").unwrap_or("");
            if !txt.is_empty() {
                plan_steps.push((st.to_string(), txt.to_string()));
            }
        }
    }

    let mut journal_traces = Vec::new();
    let mut journal_events = Vec::new();
    let mut latest_model_text = String::new();
    if let Some(jarr) = val.get("journal").and_then(Value::as_array) {
        for entry in jarr {
            let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
            let ts = entry.get("ts").and_then(Value::as_str).unwrap_or("");
            let data = entry.get("data").unwrap_or(entry);
            match kind {
                "tool.call" => {
                    let tool = str_or(data, "name", "tool").unwrap_or("tool");
                    let target = str_or(data, "summary", "command")
                        .or_else(|| str_or(data, "path", "query"))
                        .unwrap_or("执行工具调用");
                    journal_traces.push(ToolTraceItem {
                        tool_name: tool.to_string(),
                        target_summary: target.chars().take(90).collect(),
                        dot: DotSemantic::Normal,
                        status_text: "调用".to_string(),
                    });
                }
                "tool.result" => {
                    let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    if let Some(last) = journal_traces.last_mut() {
                        last.dot = if ok {
                            DotSemantic::Normal
                        } else {
                            DotSemantic::Abnormal
                        };
                        last.status_text = if ok { "完成" } else { "异常" }.to_string();
                    }
                }
                "model.text" => {
                    if let Some(txt) = str_or(data, "text", "content") {
                        latest_model_text = txt.to_string();
                    }
                }
                "model.reasoning" => {
                    if let Some(txt) = str_or(data, "text", "summary") {
                        journal_events.push((
                            format!("思考 · {}", short_ts(ts)),
                            txt.chars().take(160).collect(),
                        ));
                    }
                }
                "checkpoint" => {
                    let sum = str_or(data, "summary", "checkpointId").unwrap_or("提交存档");
                    journal_events.push((
                        format!("Checkpoint · {}", short_ts(ts)),
                        sum.chars().take(160).collect(),
                    ));
                }
                "task.input" => {
                    let inp = str_or(data, "input", "directive").unwrap_or("输入指令");
                    let src = str_or(data, "uiTagLabel", "source").unwrap_or("task.input");
                    journal_events.push((
                        format!("{src} · {}", short_ts(ts)),
                        inp.chars().take(160).collect(),
                    ));
                }
                other if other.starts_with("task.") => {
                    let note = str_or(data, "reason", "outcome")
                        .or_else(|| str_or(data, "question", "title"))
                        .unwrap_or(other);
                    journal_events.push((
                        format!("{other} · {}", short_ts(ts)),
                        note.chars().take(160).collect(),
                    ));
                }
                _ => {}
            }
        }
    }
    if output_markdown.trim().is_empty() && !latest_model_text.trim().is_empty() {
        output_markdown = latest_model_text;
    }

    store.task_details.insert(
        task_id.to_string(),
        TaskDetailView {
            task_id: task_id.to_string(),
            title,
            directive,
            status_label,
            agent_key,
            project_id,
            workspace_cwd,
            output_markdown,
            error_text,
            waiting_question,
            archived,
            pending_approval,
            changed_files,
            plan_steps,
            journal_traces,
            journal_events,
            loading: false,
        },
    );
}

fn short_ts(raw: &str) -> &str {
    if raw.len() >= 19 {
        &raw[11..19]
    } else {
        raw
    }
}

fn hydrate_design_list(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("designs").and_then(Value::as_array) else {
        return;
    };
    let mut rows = Vec::new();
    for d in arr.iter().take(20) {
        let id = str_or(d, "designId", "id").unwrap_or("design");
        let title = str_or(d, "title", "topic").unwrap_or(id);
        let status = str_or(d, "status", "phase").unwrap_or("active");
        let summary = str_or(d, "consensusSummary", "goal")
            .unwrap_or("多模型协同设计记录")
            .chars()
            .take(120)
            .collect();
        let doc_path = str_or(d, "documentPath", "docPath").map(str::to_string);
        rows.push(DesignSessionRow {
            design_id: id.to_string(),
            title: title.to_string(),
            status: status.to_string(),
            summary,
            doc_path,
        });
    }
    store.design_sessions = rows;
}

fn hydrate_fs_read(store: &mut UiV2AppStore, raw_path: &str, val: &Value) {
    if val.get("ok").and_then(Value::as_bool) == Some(false) {
        let err = str_or(val, "error", "message").unwrap_or("文档读取失败");
        store.markdown_preview_title = raw_path.to_string();
        store.markdown_preview_content = format!("读取失败：{err}");
        return;
    }
    store.markdown_preview_title = str_or(val, "name", "path")
        .unwrap_or(raw_path)
        .to_string();
    store.markdown_preview_content = val
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
}

fn extract_ask_options_value(outer: &Value) -> Vec<String> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let Some(opts) = v
        .get("pendingAsk")
        .or_else(|| v.get("pending_ask"))
        .and_then(|pa| pa.get("options"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for o in opts {
        if let Some(lbl) = o
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| o.as_str())
        {
            if !lbl.trim().is_empty() {
                out.push(lbl.trim().to_string());
            }
        }
    }
    out
}

fn hydrate_chat_send_ack(store: &mut UiV2AppStore, val: &Value) {
    if let Some(t) = val.get("task") {
        if let Some(snap) = project_task_snapshot_value(t) {
            store.live_tasks_hydrated = true;
            let _merged = store.sse_store.upsert_task_snapshot(None, snap);
            recompute_project_task_counts(store);
        }
    }
    if store.live_sync_enabled {
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
        let ak = store.active_agent_key.clone();
        queue_session_hydration(store, &ak);
    }
}

fn is_internal_noise_message(text: &str) -> bool {
    const NOISE_PREFIXES: &[&str] = &[
        "[启动自检",
        "[内置定时器唤醒",
        "[框架巡检",
        "[任务状态异常通知",
        "[子任务回执回收 · 自动唤醒",
        "[下游请示已路由至",
    ];
    let trimmed = text.trim_start();
    NOISE_PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

fn hydrate_chat_history(
    store: &mut UiV2AppStore,
    agent_key: &str,
    val: &Value,
    prepend_older: bool,
) {
    if let Some(cb) = val.get("contextBudget") {
        apply_context_budget_value(store, cb);
    }

    let Some(msgs) = val.get("messages").and_then(Value::as_array) else {
        return;
    };
    let mut min_seq = u64::MAX;
    let mut turns: Vec<ConversationTurnEntry> = Vec::new();
    for entry in msgs {
        let seq = entry.get("seq").and_then(Value::as_u64).unwrap_or(0);
        if seq > 0 && seq < min_seq {
            min_seq = seq;
        }
        let data = entry.get("data").unwrap_or(entry);
        let role = data.get("role").and_then(Value::as_str).unwrap_or("");
        let audience = data.get("audience").and_then(Value::as_str).unwrap_or("");
        let content = data
            .get("content")
            .or_else(|| data.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if is_internal_noise_message(content) {
            continue;
        }
        if role == "user" && !content.is_empty() {
            turns.push(ConversationTurnEntry {
                turn_id: format!("live-seq-{seq}"),
                seq: (seq > 0).then_some(seq),
                user_prompt: content.to_string(),
                tool_traces: Vec::new(),
                assistant_markdown: String::new(),
                deliverables: Vec::new(),
                pending_ask: None,
            });
        } else if role == "assistant" || (role == "system" && audience == "human") {
            let deliverables = parse_entry_presentations(data);
            if content.is_empty() && deliverables.is_empty() {
                continue;
            }
            if role == "assistant" {
                if let Some(last) = turns.last_mut().filter(|t| t.assistant_markdown.is_empty()) {
                    last.assistant_markdown = content.to_string();
                    last.deliverables = deliverables;
                    continue;
                }
            }
            turns.push(ConversationTurnEntry {
                turn_id: format!("live-seq-{seq}"),
                seq: (seq > 0).then_some(seq),
                user_prompt: if role == "system" {
                    "系统事件通知".to_string()
                } else {
                    format!("Agent 主动汇报 ({agent_key})")
                },
                tool_traces: vec![ToolTraceItem {
                    tool_name: "user.reply".to_string(),
                    target_summary: agent_key.to_string(),
                    dot: DotSemantic::Normal,
                    status_text: "已送达".to_string(),
                }],
                assistant_markdown: content.to_string(),
                deliverables,
                pending_ask: None,
            });
        }
    }

    if min_seq != u64::MAX {
        let prev_min = store.chat_oldest_seq.get(agent_key).copied().unwrap_or(u64::MAX);
        store
            .chat_oldest_seq
            .insert(agent_key.to_string(), if prepend_older { min_seq.min(prev_min) } else { min_seq });
    }
    let has_more = val
        .get("hasMoreBefore")
        .and_then(Value::as_bool)
        .unwrap_or(min_seq != u64::MAX && min_seq > 1 && msgs.len() >= 40);
    store.chat_has_more.insert(agent_key.to_string(), has_more);

    if prepend_older {
        let mut combined = turns;
        if let Some(existing) = store.session_turns.get(agent_key) {
            for et in existing {
                if !combined.iter().any(|c| c.turn_id == et.turn_id) {
                    combined.push(et.clone());
                }
            }
        }
        turns = combined;
    }

    if let Some(tasks_arr) = val.get("tasks").and_then(Value::as_array) {
        for t in tasks_arr {
            if let Some(snap) = project_task_snapshot_value(t) {
                store.live_tasks_hydrated = true;
                let waiting_q = snap.waiting_question.clone();
                let ask_opts = extract_ask_options_value(t);
                let tid = snap.task_id.clone();
                let title = snap.title.clone();
                let status = snap.status;
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
                if status == TaskStatus::Waiting {
                    if let Some(q_text) = waiting_q {
                        let card = AskUserCard {
                            question: q_text,
                            options: if ask_opts.is_empty() {
                                vec!["确认继续".to_string()]
                            } else {
                                ask_opts
                            },
                            resolved_choice: None,
                        };
                        if let Some(last) = turns.last_mut() {
                            last.turn_id = format!("task-{tid}");
                            last.pending_ask = Some(card);
                        } else {
                            turns.push(ConversationTurnEntry {
                                turn_id: format!("task-{tid}"),
                                seq: None,
                                user_prompt: title,
                                tool_traces: Vec::new(),
                                assistant_markdown: String::new(),
                                deliverables: Vec::new(),
                                pending_ask: Some(card),
                            });
                        }
                    }
                }
            }
        }
        recompute_project_task_counts(store);
    }

    store
        .session_turns
        .insert(agent_key.to_string(), turns.clone());
    if agent_key == store.ceo_agent_key || agent_key == "global:ceo" {
        store.ceo_turns = turns;
    } else if let Some((proj_id, role_part)) = agent_key.split_once(':') {
        if role_part == "explicit" {
            store.project_turns.insert(proj_id.to_string(), turns);
        }
    }
}

fn parse_entry_presentations(data: &Value) -> Vec<PresentItem> {
    let Some(arr) = data.get("presentations").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let label = item
            .get("label")
            .or_else(|| item.get("title"))
            .and_then(Value::as_str)
            .map(str::to_string);
        match kind {
            "markdown_file" => {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    out.push(PresentItem::MarkdownFile {
                        path: p.to_string(),
                        label,
                    });
                }
            }
            "markdown" => {
                if let Some(c) = item.get("content").and_then(Value::as_str) {
                    out.push(PresentItem::Markdown {
                        title: label,
                        content: c.to_string(),
                    });
                }
            }
            "html_file" => {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    out.push(PresentItem::HtmlFile {
                        path: p.to_string(),
                        label,
                    });
                }
            }
            "html" => {
                if let Some(h) = item
                    .get("html")
                    .or_else(|| item.get("content"))
                    .and_then(Value::as_str)
                {
                    out.push(PresentItem::Html {
                        title: label,
                        html_snippet: h.to_string(),
                    });
                }
            }
            "image" => {
                if let Some(p) = item
                    .get("path")
                    .or_else(|| item.get("url"))
                    .and_then(Value::as_str)
                {
                    out.push(PresentItem::Image {
                        path_or_url: p.to_string(),
                        caption: label,
                    });
                }
            }
            "mermaid" => {
                if let Some(code) = item
                    .get("code")
                    .or_else(|| item.get("content"))
                    .and_then(Value::as_str)
                {
                    out.push(PresentItem::Mermaid {
                        title: label,
                        code: code.to_string(),
                    });
                }
            }
            "file" => {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    out.push(PresentItem::File {
                        path: p.to_string(),
                        label,
                    });
                }
            }
            "link" => {
                if let Some(u) = item.get("url").and_then(Value::as_str) {
                    out.push(PresentItem::Link {
                        url: u.to_string(),
                        label,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn live_sync_clears_mock_seeds_hydrates_real_backend_and_dispatches_v1_parity_ops() {
        let mut store = UiV2AppStore::new(1360);
        let boot = parse_client_bootstrap_value(&json!({
            "protocolVersion": 1,
            "platform": "ios",
            "mode": "remote-ui-only",
            "activeEndpoint": "100.88.14.22:10086",
            "capabilities": {
                "remoteUiOnly": true,
                "supportsEndpointSwitcher": true
            }
        }));
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_1"), Some(boot));
        assert!(store.live_sync_enabled);
        assert!(store.projects.is_empty());
        assert!(store.ceo_turns.is_empty());
        assert!(store.queued_prompts.is_empty());
        assert!(store.sse_store.tasks().is_empty());
        assert!(store.approval_items.is_empty());
        assert!(store.pending_http_effects.len() >= 11);

        store.pending_http_effects.clear();
        on_prompt_submitted(
            &mut store,
            "检查线上截图",
            None,
            &[("image/png".to_string(), "YWJj".to_string())],
        );
        assert_eq!(store.pending_http_effects.len(), 1);
        assert!(store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap()
            .contains("\"images\":[{\"mimeType\":\"image/png\",\"dataUrl\":\"data:image/png;base64,YWJj\"}]"));

        ingest_http_response(
            &mut store,
            "startup_gate",
            200,
            "application/json",
            r#"{"gate":{"paused":true,"reason":"重启风暴保护中"}}"#,
        );
        assert_eq!(
            store.startup_gate_reason.as_deref(),
            Some("重启风暴保护中")
        );
        store.pending_http_effects.clear();
        on_generic_backend_op(
            &mut store,
            "runtime",
            "global",
            "resolve_startup_gate",
            "true",
            "",
            "",
        );
        assert!(store.startup_gate_reason.is_none());
        assert_eq!(
            store.pending_http_effects[0].request.route_key,
            "runtime.resolve_startup_gate"
        );

        ingest_http_response(
            &mut store,
            "workspaces",
            200,
            "application/json",
            r#"{"globalProjects":[{"id":"global","name":"全局总控","agents":[{"key":"global:ceo","role":"ceo","name":"CEO"},{"key":"global:auditor","role":"auditor","name":"Auditor"}]}],"workspaces":[{"id":"ws-1","name":"ProdCore","cwd":"/srv/core","projects":[{"id":"core-api","name":"Core API","cwd":"/srv/core","agents":[{"key":"core-api:explicit","role":"explicit","name":"交互 Agent"},{"key":"core-api:implicit","role":"implicit","name":"隐式 Agent"}]}]}]}"#,
        );
        assert_eq!(store.workspaces.len(), 1);
        assert_eq!(store.projects.len(), 1);
        assert_eq!(store.projects[0].id, "core-api");

        ingest_http_response(
            &mut store,
            "chat:global:ceo",
            200,
            "application/json",
            r#"{"messages":[{"seq":10,"kind":"chat.message","data":{"role":"user","content":"报一下状态"}},{"seq":11,"kind":"chat.message","data":{"role":"assistant","content":"全部节点绿灯运行中"}}],"hasMoreBefore":true,"contextBudget":{"usedTokens":18400,"windowTokens":262144}}"#,
        );
        assert_eq!(store.ceo_turns.len(), 1);
        assert_eq!(store.chat_oldest_seq.get("global:ceo"), Some(&10));
        assert_eq!(store.chat_has_more.get("global:ceo"), Some(&true));

        ingest_http_response(
            &mut store,
            "chat_older:global:ceo",
            200,
            "application/json",
            r#"{"messages":[{"seq":4,"kind":"chat.message","data":{"role":"user","content":"早期对话"}},{"seq":5,"kind":"chat.message","data":{"role":"assistant","content":"早期回复"}}],"hasMoreBefore":false}"#,
        );
        assert_eq!(store.ceo_turns.len(), 2);
        assert_eq!(store.ceo_turns[0].user_prompt, "早期对话");

        ingest_http_response(
            &mut store,
            "vault_list",
            200,
            "application/json",
            r#"{"entries":[{"deviceKey":"hk-vps","label":"香港 VPS","username":"root","hasSudoPassword":true,"hasSshPassword":true}]}"#,
        );
        assert_eq!(store.vault_entries.len(), 1);

        ingest_http_response(
            &mut store,
            "usage_stats",
            200,
            "application/json",
            r#"{"summary":{"totalTokens":125400,"inputTokens":90000,"outputTokens":35400,"calls":18,"avgLatencyMs":420,"cacheHitRate":74,"errorCalls":0},"byModel":[{"model":"gpt-5.3-codex","calls":12,"totalTokens":98000,"cacheHitRate":80}]}"#,
        );
        assert!(store.usage_kpis.is_some());
    }
}
