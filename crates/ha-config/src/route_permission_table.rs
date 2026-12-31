//! Formal `Actor × Channel × Target → Effect` permission matrix for HTTP, kernel-tool,
//! ACP and cluster-envelope routes.
//!
//! Each row models a channel-level permission law. Route/tool-specific guards remain
//! authoritative in their own contract tables (`HTTP_UI_OP_CONTRACT_TABLE`,
//! `OPERATION_CONTRACT_TABLE`, `HTTP_PROTOCOL_ROUTE_TABLE`, `ACP_OP_CONTRACT_TABLE`,
//! `ZTERM_TOPIC_ROUTE_TABLE`); this matrix records which actor/channel namespace
//! grants and which guard class governs the route family.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutePermissionRow {
    pub actor: &'static str,
    pub channel: &'static str,
    pub target: &'static str,
    pub effect: &'static str,
    pub guard: &'static str,
}

const fn rp(
    actor: &'static str,
    channel: &'static str,
    target: &'static str,
    effect: &'static str,
    guard: &'static str,
) -> RoutePermissionRow {
    RoutePermissionRow { actor, channel, target, effect, guard }
}

// @table:permissions object=RoutePermissionMatrix module=route_permission_table
pub const ROUTE_PERMISSION_MATRIX_TABLE: &[RoutePermissionRow] = &[
    rp("human", "http_api", "agent.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "approval_inbox.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "bug.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "chat_queue.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "cluster.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "connection_route.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "config.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "daemon.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "design.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "fs.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "hot_override.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "memory.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "memory_conflict.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "node.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "patrol.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "plugin.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "upgrade.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "mcp.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "project.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "provider.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "qqbot.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "runtime.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "stats.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "storage.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "system.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "task.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "ticket.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "vault.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "workspace.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_api", "zterm.*", "allow", "http_ui_op_contract_gate"),
    rp("human", "http_query", "agent.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "bedrock.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "chat.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "checkpoint.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "cluster.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "connection_route.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "daemon.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "design.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "fs.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "memory.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "patrol.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "plugin.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "upgrade.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "project.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "provider.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "qqbot.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "runtime.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "storage.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "task.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "tech_master_evolution.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "hot_override.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "vault.*", "allow", "http_query_readonly_gate"),
    rp("human", "http_query", "zterm.*", "allow", "http_query_readonly_gate"),
    rp("any", "kernel_tool", "android.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "approval.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "ask.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "board.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "browser.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "bug.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "charter.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "checkpoint.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "cluster.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "code.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "cua.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "comm.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "desktop.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "edge.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "escalate.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "evo.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "exec.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "file.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "fs.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "gov.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "image.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "inbox.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "ledger.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "mcp.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "media.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "memory.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "mobile.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "node.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "patrol.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "permission.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "plan.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "plugin.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "upgrade.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "policy.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "qqbot.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "remote.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "review.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "schedule.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "scope.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "session.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "swarm.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "task.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "tech_master.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "ticket.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "timer.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "tool.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "turn.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "user.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "vault.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "vdag.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "vscreen.*", "allow", "operation_contract_permission"),
    rp("any", "kernel_tool", "workspace.*", "allow", "operation_contract_permission"),
    rp("http_client", "http_gateway", "/api/op/{resource}/{id}", "allow", "http_op_contract_gate"),
    rp("http_client", "http_gateway", "/api/query/{resource}/{view}", "allow", "http_query_readonly_gate"),
    rp("http_client", "http_gateway", "/acp", "allow", "acp_jsonrpc_contract_gate"),
    rp("http_client", "http_gateway", "/acp/events", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/meta", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/nodes", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/nodes/metrics", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/nodes/{node_id}/proxy/{*rest}", "allow", "cluster_node_proxy_gate"),
    rp("http_client", "http_gateway", "/api/nodes/{node_id}/upgrade", "allow", "cluster_ota_only"),
    rp("http_client", "http_gateway", "/api/nodes/upgrade-all", "allow", "cluster_ota_only"),
    rp("http_client", "http_gateway", "/api/daemon/releases/artifacts", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/daemon/releases/artifacts/{os}/{arch}", "allow", "daemon_ota_stage_gate"),
    rp("http_client", "http_gateway", "/api/daemon/releases/download/{os}/{arch}", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/daemon/releases/ui-bundle", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/daemon/update/status", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/daemon/update/stage", "allow", "daemon_ota_stage_gate"),
    rp("http_client", "http_gateway", "/api/daemon/update/notify", "allow", "daemon_ota_stage_gate"),
    rp("http_client", "http_gateway", "/api/daemon/update/pull", "allow", "daemon_ota_stage_gate"),
    rp("http_client", "http_gateway", "/api/daemon/upgrade", "allow", "daemon_ota_stage_gate"),
    rp("http_client", "http_gateway", "/api/cluster/envelope", "allow", "cluster_lease_fence"),
    rp("http_client", "http_gateway", "/api/cluster/provider-error", "allow", "cluster_peer_gate"),
    rp("http_client", "http_gateway", "/api/qqbot/inbound", "allow", "qqbot_pairing_gate"),
    rp("http_client", "http_gateway", "/api/patrol/{project_id}/receive", "allow", "project_scoped"),
    rp("http_client", "http_gateway", "/api/patrol/events", "allow", "patrol_pool_gate"),
    rp("http_client", "http_gateway", "/api/browser/nodes", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/browser/op", "allow", "browser_arbitrator_gate"),
    rp("http_client", "http_gateway", "/api/browser/frame", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/browser/input", "allow", "browser_human_takeover_gate"),
    rp("http_client", "http_gateway", "/api/browser/takeover-intent", "allow", "browser_human_takeover_gate"),
    rp("http_client", "http_gateway", "/api/health", "allow", "public_health_probe"),
    rp("http_client", "http_gateway", "/api/liveness", "allow", "public_health_probe"),
    rp("http_client", "http_gateway", "/api/state/snapshot", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/runtime/status", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/events", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/providers", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/providers/health", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/stats/usage", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/system/metrics", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/system/ui-schema", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/projects/{project_id}/swarm-board", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/safety-guard", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/android/storage-policy", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/storage/usage", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/storage/list", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/storage/read", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/storage/cleanup", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/device-security", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/sandbox/status", "allow", "sandbox_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/sandbox/toggle", "allow", "sandbox_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/sandbox/exec", "allow", "sandbox_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/sandbox/mirror", "allow", "sandbox_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/sandbox/reset", "allow", "sandbox_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/a11y/status", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/a11y/action", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/browser/status", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/browser/op", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/android/browser/search", "allow", "android_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/vscreen/status", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/vscreen/create", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/vscreen/destroy", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/vscreen/launch", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/vscreen/observe", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/vscreen/act", "allow", "vscreen_peer_auth_gate"),
    rp("http_client", "http_gateway", "/api/zterm/status", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/zterm/login", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/zterm/logout", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/zterm/machines", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/zterm/exec", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/zterm/peer-exec", "allow", "zterm_peer_exec_auth_gate"),
    rp("http_client", "http_gateway", "/api/mcp/servers", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/skills", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/mcp/servers/{name}", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/mcp/servers/{name}/probe", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/mcp/servers/{name}/events", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/mcp/event-subscriptions", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/mcp/event-subscriptions/{id}", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/mcp/event-subscriptions/{id}/pause", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/mcp/event-subscriptions/{id}/resume", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/mcp/webhooks/{subscription_id}", "allow", "mcp_webhook_hmac_gate"),
    rp("http_client", "http_gateway", "/api/mcp/external-candidates", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/mcp/import", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/workspaces", "allow", "workspace_registry_gate"),
    rp("http_client", "http_gateway", "/api/agents/{key}/state", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/agents/{key}/debug-context", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/agents/{key}/paths", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/approvals/inbox", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/memory/pending", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/bugs", "allow", "project_scoped"),
    rp("http_client", "http_gateway", "/api/designs/{design_id}/document", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/tasks", "allow", "external_explicit_target_gate"),
    rp("http_client", "http_gateway", "/api/tasks/{id}", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/tasks/{id}/kernel-tool", "allow", "kernel_tool_contract_gate"),
    rp("http_client", "http_gateway", "/api/tasks/{id}/steer", "allow", "explicit_or_ceo_target_only"),
    rp("http_client", "http_gateway", "/api/tasks/{id}/journal", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/checkpoints/backfill-three-tier", "allow", "human_only_law"),
    rp("http_client", "http_gateway", "/api/chat", "allow", "explicit_or_ceo_intake_gate"),
    rp("http_client", "http_gateway", "/api/chat/history", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/api/chat/sessions/search", "allow", "auth_middleware_readonly"),
    rp("http_client", "http_gateway", "/", "allow", "static_ui_public"),
    rp("http_client", "http_gateway", "/updates/{file}", "allow", "static_ui_public"),
    rp("external_acp", "acp_jsonrpc", "initialize", "allow", "acp_readonly_handshake"),
    rp("external_acp", "acp_jsonrpc", "session/new", "allow", "acp_session_scope"),
    rp("external_acp", "acp_jsonrpc", "session/load", "allow", "acp_session_scope"),
    rp("external_acp", "acp_jsonrpc", "session/prompt", "allow", "explicit_only_target_gate"),
    rp("external_acp", "acp_jsonrpc", "session/cancel", "allow", "acp_session_scope"),
    rp("external_acp", "acp_jsonrpc", "session/permission_response", "allow", "external_channel_approval_gate"),
    rp("external_acp", "acp_jsonrpc", "ha/approval.resolve", "allow", "external_channel_approval_gate"),
    rp("external_acp", "acp_jsonrpc", "ha/meta", "allow", "acp_readonly_meta"),
    rp("external_acp", "acp_jsonrpc", "ha/cluster.status", "allow", "acp_readonly_cluster"),
    rp("external_acp", "acp_jsonrpc", "ha/tasks.list", "allow", "acp_readonly_query"),
    rp("cluster_peer", "zterm_envelope", "CLUSTER_PROTOCOL_VERSION", "allow", "zterm_cluster_lease_fence"),
    rp("cluster_peer", "zterm_envelope", "CLUSTER_TICKET_DISPATCH_PROTOCOL", "allow", "zterm_cluster_lease_fence"),
    rp("cluster_peer", "zterm_envelope", "CLUSTER_TICKET_REPORT_PROTOCOL", "allow", "zterm_cluster_lease_fence"),
    rp("cluster_peer", "zterm_envelope", "qqbot.send", "allow", "zterm_authenticated_peer"),
    rp("cluster_peer", "zterm_envelope", "qqbot.inbound", "allow", "zterm_authenticated_peer"),
    rp("cluster_peer", "zterm_envelope", "provider.error", "allow", "zterm_authenticated_peer"),
    rp("cluster_peer", "zterm_envelope", "workspace.sync", "allow", "zterm_authenticated_peer"),
    rp("cluster_peer", "zterm_envelope", "ticket.create", "allow", "zterm_project_scope_gate"),
    rp("cluster_peer", "zterm_envelope", "ticket.resolved", "allow", "zterm_origin_ticket_gate"),
    rp("cluster_peer", "zterm_envelope", "ticket.rejected", "allow", "zterm_origin_ticket_gate"),
    rp("cluster_peer", "zterm_envelope", "comm.send", "allow", "zterm_explicit_target_coercion"),
    rp("cluster_peer", "zterm_envelope", "remote.ask_ceo", "allow", "zterm_explicit_target_coercion"),
    rp("cluster_peer", "zterm_envelope", "ZTERM_HTTP_REQ_TOPIC", "allow", "zterm_local_bearer_tunnel"),
    rp("cluster_peer", "zterm_envelope", "ZTERM_UDP_OFFER_TOPIC", "allow", "zterm_udp_punch_signaling"),
    rp("cluster_peer", "zterm_envelope", "ZTERM_UDP_ANSWER_TOPIC", "allow", "zterm_udp_punch_signaling"),
    rp("cluster_peer", "zterm_envelope", "ZTERM_HTTP_RESP_TOPIC", "allow", "zterm_local_bearer_tunnel"),
    rp("cluster_peer", "zterm_envelope", "ZTERM_SSE_SUB_TOPIC", "allow", "zterm_local_bearer_tunnel"),
    rp("cluster_peer", "zterm_envelope", "ZTERM_SSE_EVENT_TOPIC", "allow", "zterm_local_bearer_tunnel"),
];

/// Stable denial reason returned by `authorize_route_permission` when no
/// matching allow rule is granted for the requested actor/channel/target.
pub const ROUTE_PERMISSION_DENIED: &str = "route_permission_denied";

/// Matches a permission target pattern against a concrete route/tool/method
/// target. Patterns ending in `.*` match the dot-delimited prefix; path-like
/// targets must match exactly (same semantics as the table audit tool).
pub fn route_permission_target_matches(pattern: &str, target: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix(".*") {
        target.starts_with(prefix) && target.as_bytes().get(prefix.len()) == Some(&b'.')
    } else {
        pattern == target
    }
}

/// Authorizes one actor/channel/target triple through `appsdk_table_engine::authorize`.
/// `denied` is returned when no row matches or the matched row's effect is not `allow`;
/// ambiguous rows surface `TABLE_RULE_AMBIGUOUS` instead of hiding behind a denial.
pub fn authorize_route_permission_in<'a>(
    rows: &'a [RoutePermissionRow],
    actor: &str,
    channel: &str,
    target: &str,
) -> Result<&'a RoutePermissionRow, &'static str> {
    appsdk_table_engine::authorize(
        rows,
        |row| {
            row.actor == actor
                && row.channel == channel
                && route_permission_target_matches(row.target, target)
        },
        |row| row.effect == "allow",
        ROUTE_PERMISSION_DENIED,
        |_row| Ok(()),
    )
}

/// Authorizes a route/tool/method target against the formal permission matrix.
pub fn authorize_route_permission(
    actor: &str,
    channel: &str,
    target: &str,
) -> Result<&'static RoutePermissionRow, &'static str> {
    authorize_route_permission_in(ROUTE_PERMISSION_MATRIX_TABLE, actor, channel, target)
}


/// Resolve the authoritative guard class for an exact HTTP gateway route path.
pub fn http_gateway_route_guard(path: &str) -> &'static str {
    appsdk_table_engine::find_rule(ROUTE_PERMISSION_MATRIX_TABLE, |row| {
        row.channel == "http_gateway" && row.target == path
    })
    .expect("ROUTE_PERMISSION_MATRIX_TABLE http_gateway rules must be conflict-free")
    .map(|row| row.guard)
    .expect("HTTP gateway route must be declared in ROUTE_PERMISSION_MATRIX_TABLE")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HTTP_UI_OP_CONTRACT_TABLE;
    use std::collections::BTreeSet;

    fn covered(target: &str) -> bool {
        super::ROUTE_PERMISSION_MATRIX_TABLE.iter().any(|row| {
            row.target == target
                || row
                    .target
                    .strip_suffix(".*")
                    .is_some_and(|prefix| target.starts_with(prefix) && target.as_bytes().get(prefix.len()) == Some(&b'.'))
        })
    }

    #[test]
    fn route_permission_matrix_rows_are_complete_and_unique() {
        let mut seen = BTreeSet::new();
        for row in ROUTE_PERMISSION_MATRIX_TABLE {
            assert!(
                !row.actor.is_empty()
                    && !row.channel.is_empty()
                    && !row.target.is_empty()
                    && !row.effect.is_empty()
                    && !row.guard.is_empty(),
                "RoutePermissionMatrix row must not contain empty fields: {row:?}"
            );
            assert!(
                seen.insert((row.actor, row.channel, row.target)),
                "duplicate RoutePermissionMatrix row for {} / {} / {}",
                row.actor,
                row.channel,
                row.target
            );
        }
    }

    #[test]
    fn every_http_ui_op_route_is_covered_by_permission_matrix() {
        for row in HTTP_UI_OP_CONTRACT_TABLE {
            assert!(
                covered(row.route),
                "HTTP UI op route `{}` has no RoutePermissionMatrix coverage",
                row.route
            );
        }
    }

    #[test]
    fn authorize_route_permission_allows_known_routes_and_prefix_families() {
        assert!(authorize_route_permission("human", "http_api", "task.stop").is_ok());
        assert!(authorize_route_permission("human", "http_query", "task.detail").is_ok());
        assert!(authorize_route_permission("any", "kernel_tool", "swarm.spawn").is_ok());
        assert!(authorize_route_permission("http_client", "http_gateway", "/api/health").is_ok());
        assert!(authorize_route_permission("external_acp", "acp_jsonrpc", "session/prompt").is_ok());
        assert!(authorize_route_permission("cluster_peer", "zterm_envelope", "ZTERM_HTTP_REQ_TOPIC").is_ok());
    }

    #[test]
    fn authorize_route_permission_denies_unknown_target_and_wrong_actor_channel() {
        assert_eq!(
            authorize_route_permission("human", "http_api", "unknown_resource.op"),
            Err(ROUTE_PERMISSION_DENIED),
            "unknown resource family must be denied by the matrix"
        );
        assert_eq!(
            authorize_route_permission("http_client", "http_gateway", "/api/not-a-route"),
            Err(ROUTE_PERMISSION_DENIED)
        );
        // Prefix match requires a dot boundary: `taskx.stop` must not match `task.*`.
        assert_eq!(
            authorize_route_permission("human", "http_api", "taskx.stop"),
            Err(ROUTE_PERMISSION_DENIED)
        );
        assert_eq!(
            authorize_route_permission("cluster_peer", "http_api", "task.stop"),
            Err(ROUTE_PERMISSION_DENIED)
        );
        assert_eq!(
            authorize_route_permission("human", "acp_jsonrpc", "session/prompt"),
            Err(ROUTE_PERMISSION_DENIED)
        );
    }

    #[test]
    fn authorize_route_permission_honors_explicit_deny_effect_and_rejects_ambiguity() {
        let rows = [
            rp("human", "http_api", "task.*", "deny", "explicit_deny"),
            rp("human", "http_api", "bug.*", "allow", "g1"),
            rp("human", "http_api", "bug.*", "allow", "g2"),
        ];
        assert_eq!(
            authorize_route_permission_in(&rows, "human", "http_api", "task.stop"),
            Err(ROUTE_PERMISSION_DENIED),
            "effect=deny rows must not authorize"
        );
        assert_eq!(
            authorize_route_permission_in(&rows, "human", "http_api", "bug.create"),
            Err("TABLE_RULE_AMBIGUOUS"),
            "ambiguous matching rows must surface conflict, not deny/pass"
        );
    }
}
