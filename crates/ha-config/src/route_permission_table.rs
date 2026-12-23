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

// @table:permissions object=RoutePermissionMatrix module=route_permission_table
pub const ROUTE_PERMISSION_MATRIX_TABLE: &[RoutePermissionRow] = &[
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "agent.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "approval_inbox.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "bug.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "chat_queue.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "cluster.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "connection_route.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "config.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "daemon.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "design.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "fs.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "hot_override.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "memory.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "memory_conflict.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "node.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "patrol.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "mcp.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "project.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "provider.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "qqbot.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "runtime.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "stats.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "system.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "task.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "ticket.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "vault.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "workspace.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_api",
        target: "zterm.*",
        effect: "allow",
        guard: "http_ui_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "agent.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "chat.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "checkpoint.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "cluster.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "connection_route.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "daemon.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "design.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "fs.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "memory.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "patrol.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "project.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "provider.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "qqbot.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "runtime.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "task.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "tech_master_evolution.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "hot_override.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "vault.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "human",
        channel: "http_query",
        target: "zterm.*",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "approval.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "ask.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "board.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "browser.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "bug.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "checkpoint.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "code.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "cua.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "comm.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "edge.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "escalate.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "exec.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "file.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "fs.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "image.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "inbox.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "ledger.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "mcp.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "memory.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "node.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "patrol.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "permission.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "plan.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "policy.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "qqbot.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "remote.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "review.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "schedule.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "scope.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "session.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "swarm.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "task.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "tech_master.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "ticket.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "timer.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "tool.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "turn.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "user.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "vault.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "vdag.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "any",
        channel: "kernel_tool",
        target: "workspace.*",
        effect: "allow",
        guard: "operation_contract_permission",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/op/{resource}/{id}",
        effect: "allow",
        guard: "http_op_contract_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/query/{resource}/{view}",
        effect: "allow",
        guard: "http_query_readonly_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/acp",
        effect: "allow",
        guard: "acp_jsonrpc_contract_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/acp/events",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/meta",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/nodes",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/nodes/metrics",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/nodes/{node_id}/proxy/{*rest}",
        effect: "allow",
        guard: "cluster_node_proxy_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/nodes/{node_id}/upgrade",
        effect: "allow",
        guard: "cluster_ota_only",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/nodes/upgrade-all",
        effect: "allow",
        guard: "cluster_ota_only",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/releases/artifacts",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/releases/artifacts/{os}/{arch}",
        effect: "allow",
        guard: "daemon_ota_stage_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/releases/download/{os}/{arch}",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/releases/ui-bundle",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/update/status",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/update/stage",
        effect: "allow",
        guard: "daemon_ota_stage_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/update/notify",
        effect: "allow",
        guard: "daemon_ota_stage_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/update/pull",
        effect: "allow",
        guard: "daemon_ota_stage_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/daemon/upgrade",
        effect: "allow",
        guard: "daemon_ota_stage_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/cluster/envelope",
        effect: "allow",
        guard: "cluster_lease_fence",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/cluster/provider-error",
        effect: "allow",
        guard: "cluster_peer_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/qqbot/inbound",
        effect: "allow",
        guard: "qqbot_pairing_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/patrol/{project_id}/receive",
        effect: "allow",
        guard: "project_scoped",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/patrol/events",
        effect: "allow",
        guard: "patrol_pool_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/browser/nodes",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/browser/op",
        effect: "allow",
        guard: "browser_arbitrator_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/browser/frame",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/browser/input",
        effect: "allow",
        guard: "browser_human_takeover_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/browser/takeover-intent",
        effect: "allow",
        guard: "browser_human_takeover_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/health",
        effect: "allow",
        guard: "public_health_probe",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/liveness",
        effect: "allow",
        guard: "public_health_probe",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/state/snapshot",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/runtime/status",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/events",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/providers",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/providers/health",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/stats/usage",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/system/metrics",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/system/ui-schema",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/projects/{project_id}/swarm-board",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/safety-guard",
        effect: "allow",
        guard: "human_only_law",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/mcp/servers",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/skills",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/mcp/servers/{name}",
        effect: "allow",
        guard: "human_only_law",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/mcp/servers/{name}/probe",
        effect: "allow",
        guard: "human_only_law",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/mcp/external-candidates",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/mcp/import",
        effect: "allow",
        guard: "human_only_law",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/workspaces",
        effect: "allow",
        guard: "workspace_registry_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/agents/{key}/state",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/agents/{key}/debug-context",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/agents/{key}/paths",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/approvals/inbox",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/memory/pending",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/bugs",
        effect: "allow",
        guard: "project_scoped",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/designs/{design_id}/document",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/tasks",
        effect: "allow",
        guard: "external_explicit_target_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/tasks/{id}",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/tasks/{id}/kernel-tool",
        effect: "allow",
        guard: "kernel_tool_contract_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/tasks/{id}/steer",
        effect: "allow",
        guard: "explicit_or_ceo_target_only",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/tasks/{id}/journal",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/chat",
        effect: "allow",
        guard: "explicit_or_ceo_intake_gate",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/api/chat/history",
        effect: "allow",
        guard: "auth_middleware_readonly",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/",
        effect: "allow",
        guard: "static_ui_public",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/app.js",
        effect: "allow",
        guard: "static_ui_public",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/styles.css",
        effect: "allow",
        guard: "static_ui_public",
    },
    RoutePermissionRow {
        actor: "http_client",
        channel: "http_gateway",
        target: "/updates/{file}",
        effect: "allow",
        guard: "static_ui_public",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "initialize",
        effect: "allow",
        guard: "acp_readonly_handshake",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "session/new",
        effect: "allow",
        guard: "acp_session_scope",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "session/load",
        effect: "allow",
        guard: "acp_session_scope",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "session/prompt",
        effect: "allow",
        guard: "explicit_only_target_gate",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "session/cancel",
        effect: "allow",
        guard: "acp_session_scope",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "session/permission_response",
        effect: "allow",
        guard: "external_channel_approval_gate",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "ha/approval.resolve",
        effect: "allow",
        guard: "external_channel_approval_gate",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "ha/meta",
        effect: "allow",
        guard: "acp_readonly_meta",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "ha/cluster.status",
        effect: "allow",
        guard: "acp_readonly_cluster",
    },
    RoutePermissionRow {
        actor: "external_acp",
        channel: "acp_jsonrpc",
        target: "ha/tasks.list",
        effect: "allow",
        guard: "acp_readonly_query",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "CLUSTER_PROTOCOL_VERSION",
        effect: "allow",
        guard: "zterm_cluster_lease_fence",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "CLUSTER_TICKET_DISPATCH_PROTOCOL",
        effect: "allow",
        guard: "zterm_cluster_lease_fence",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "CLUSTER_TICKET_REPORT_PROTOCOL",
        effect: "allow",
        guard: "zterm_cluster_lease_fence",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "qqbot.send",
        effect: "allow",
        guard: "zterm_authenticated_peer",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "qqbot.inbound",
        effect: "allow",
        guard: "zterm_authenticated_peer",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "provider.error",
        effect: "allow",
        guard: "zterm_authenticated_peer",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "workspace.sync",
        effect: "allow",
        guard: "zterm_authenticated_peer",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ticket.create",
        effect: "allow",
        guard: "zterm_project_scope_gate",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ticket.resolved",
        effect: "allow",
        guard: "zterm_origin_ticket_gate",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ticket.rejected",
        effect: "allow",
        guard: "zterm_origin_ticket_gate",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "comm.send",
        effect: "allow",
        guard: "zterm_explicit_target_coercion",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "remote.ask_ceo",
        effect: "allow",
        guard: "zterm_explicit_target_coercion",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ZTERM_HTTP_REQ_TOPIC",
        effect: "allow",
        guard: "zterm_local_bearer_tunnel",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ZTERM_UDP_OFFER_TOPIC",
        effect: "allow",
        guard: "zterm_udp_punch_signaling",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ZTERM_UDP_ANSWER_TOPIC",
        effect: "allow",
        guard: "zterm_udp_punch_signaling",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ZTERM_HTTP_RESP_TOPIC",
        effect: "allow",
        guard: "zterm_local_bearer_tunnel",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ZTERM_SSE_SUB_TOPIC",
        effect: "allow",
        guard: "zterm_local_bearer_tunnel",
    },
    RoutePermissionRow {
        actor: "cluster_peer",
        channel: "zterm_envelope",
        target: "ZTERM_SSE_EVENT_TOPIC",
        effect: "allow",
        guard: "zterm_local_bearer_tunnel",
    },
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
            RoutePermissionRow {
                actor: "human",
                channel: "http_api",
                target: "task.*",
                effect: "deny",
                guard: "explicit_deny",
            },
            RoutePermissionRow {
                actor: "human",
                channel: "http_api",
                target: "bug.*",
                effect: "allow",
                guard: "g1",
            },
            RoutePermissionRow {
                actor: "human",
                channel: "http_api",
                target: "bug.*",
                effect: "allow",
                guard: "g2",
            },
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
