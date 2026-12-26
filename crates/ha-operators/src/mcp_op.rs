//! Pure table-driven MCP (Model Context Protocol) operators, JSON-RPC 2.0 wire builders,
//! SSE/JSON response parsers, canonical schema sorting, and static KV-cache catalog rendering.
//!
//! Zero network or subprocess I/O lives in this module. All runtime execution lives in
//! `ha-runtime/src/mcp/`.

use crate::fsm::{resolve_role_profile_id, RoleProfileId};
use ha_types::{
    ConsoleAgentRole, McpResourceInfo, McpServerCatalogEntry, McpToolInfo, McpTransportKind,
    SubagentRole,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use pipeline_runtime::operators::parse_gate;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const DEFAULT_MCP_TOOL_OUTPUT_MAX_CHARS: usize = 24_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTransportAdmissionDecision {
    Allow(McpTransportKind),
    RejectMissingEndpoint,
    RejectAmbiguousEndpoint,
    RejectTransportFieldMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpTransportAdmissionRow {
    pub explicit_transport: Option<McpTransportKind>,
    pub has_command: bool,
    pub has_url: bool,
    pub decision: McpTransportAdmissionDecision,
}

// @table:decisions object=McpTransportAdmission module=mcp_op
pub const MCP_TRANSPORT_ADMISSION_TABLE: &[McpTransportAdmissionRow] = &[
    // Explicit None (auto-infer from endpoint field)
    McpTransportAdmissionRow {
        explicit_transport: None,
        has_command: false,
        has_url: false,
        decision: McpTransportAdmissionDecision::RejectMissingEndpoint,
    },
    McpTransportAdmissionRow {
        explicit_transport: None,
        has_command: true,
        has_url: false,
        decision: McpTransportAdmissionDecision::Allow(McpTransportKind::Stdio),
    },
    McpTransportAdmissionRow {
        explicit_transport: None,
        has_command: false,
        has_url: true,
        decision: McpTransportAdmissionDecision::Allow(McpTransportKind::StreamableHttp),
    },
    McpTransportAdmissionRow {
        explicit_transport: None,
        has_command: true,
        has_url: true,
        decision: McpTransportAdmissionDecision::RejectAmbiguousEndpoint,
    },
    // Explicit Stdio
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::Stdio),
        has_command: true,
        has_url: false,
        decision: McpTransportAdmissionDecision::Allow(McpTransportKind::Stdio),
    },
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::Stdio),
        has_command: false,
        has_url: false,
        decision: McpTransportAdmissionDecision::RejectMissingEndpoint,
    },
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::Stdio),
        has_command: false,
        has_url: true,
        decision: McpTransportAdmissionDecision::RejectTransportFieldMismatch,
    },
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::Stdio),
        has_command: true,
        has_url: true,
        decision: McpTransportAdmissionDecision::RejectAmbiguousEndpoint,
    },
    // Explicit StreamableHttp
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::StreamableHttp),
        has_command: false,
        has_url: true,
        decision: McpTransportAdmissionDecision::Allow(McpTransportKind::StreamableHttp),
    },
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::StreamableHttp),
        has_command: false,
        has_url: false,
        decision: McpTransportAdmissionDecision::RejectMissingEndpoint,
    },
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::StreamableHttp),
        has_command: true,
        has_url: false,
        decision: McpTransportAdmissionDecision::RejectTransportFieldMismatch,
    },
    McpTransportAdmissionRow {
        explicit_transport: Some(McpTransportKind::StreamableHttp),
        has_command: true,
        has_url: true,
        decision: McpTransportAdmissionDecision::RejectAmbiguousEndpoint,
    },
];

pub fn evaluate_mcp_transport_admission(
    explicit_transport: Option<McpTransportKind>,
    has_command: bool,
    has_url: bool,
) -> Result<McpTransportKind, String> {
    let row = appsdk_table_engine::find_rule(MCP_TRANSPORT_ADMISSION_TABLE, |r| {
        r.explicit_transport == explicit_transport
            && r.has_command == has_command
            && r.has_url == has_url
    })
    .map_err(|code| format!("MCP_TRANSPORT_ADMISSION_TABLE error: {code}"))?
    .ok_or_else(|| "MCP_TRANSPORT_ADMISSION_TABLE no matching rule".to_string())?;
    match row.decision {
        McpTransportAdmissionDecision::Allow(kind) => Ok(kind),
        McpTransportAdmissionDecision::RejectMissingEndpoint => {
            Err("MCP server config requires either `command` (stdio) or `url` (streamable_http)".to_string())
        }
        McpTransportAdmissionDecision::RejectAmbiguousEndpoint => {
            Err("MCP server config must not specify both `command` and `url`".to_string())
        }
        McpTransportAdmissionDecision::RejectTransportFieldMismatch => {
            Err("MCP server `transport` does not match the provided `command`/`url` field".to_string())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpCallAdmissionDecision {
    Allow,
    RejectServerDisabled,
    RejectToolDisabled,
    RejectReadonlyRoleMutatingTool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpCallAdmissionRow {
    pub server_enabled: Option<bool>,
    pub tool_disabled: Option<bool>,
    pub is_readonly_role: Option<bool>,
    pub tool_is_readonly_allowed: Option<bool>,
    pub decision: McpCallAdmissionDecision,
}

// @table:decisions object=McpToolCallAdmission module=mcp_op
pub const MCP_CALL_ADMISSION_TABLE: &[McpCallAdmissionRow] = &[
    McpCallAdmissionRow {
        server_enabled: Some(false),
        tool_disabled: None,
        is_readonly_role: None,
        tool_is_readonly_allowed: None,
        decision: McpCallAdmissionDecision::RejectServerDisabled,
    },
    McpCallAdmissionRow {
        server_enabled: Some(true),
        tool_disabled: Some(true),
        is_readonly_role: None,
        tool_is_readonly_allowed: None,
        decision: McpCallAdmissionDecision::RejectToolDisabled,
    },
    McpCallAdmissionRow {
        server_enabled: Some(true),
        tool_disabled: Some(false),
        is_readonly_role: Some(true),
        tool_is_readonly_allowed: Some(false),
        decision: McpCallAdmissionDecision::RejectReadonlyRoleMutatingTool,
    },
    McpCallAdmissionRow {
        server_enabled: Some(true),
        tool_disabled: Some(false),
        is_readonly_role: Some(true),
        tool_is_readonly_allowed: Some(true),
        decision: McpCallAdmissionDecision::Allow,
    },
    McpCallAdmissionRow {
        server_enabled: Some(true),
        tool_disabled: Some(false),
        is_readonly_role: Some(false),
        tool_is_readonly_allowed: None,
        decision: McpCallAdmissionDecision::Allow,
    },
];

pub fn evaluate_mcp_tool_call_admission(
    server_enabled: bool,
    tool_disabled: bool,
    is_readonly_role: bool,
    tool_is_readonly_allowed: bool,
) -> Result<(), String> {
    let m = |opt: Option<bool>, val: bool| opt.is_none_or(|expected| expected == val);
    let row = appsdk_table_engine::find_rule(MCP_CALL_ADMISSION_TABLE, |r| {
        m(r.server_enabled, server_enabled)
            && m(r.tool_disabled, tool_disabled)
            && m(r.is_readonly_role, is_readonly_role)
            && m(r.tool_is_readonly_allowed, tool_is_readonly_allowed)
    })
    .map_err(|code| format!("MCP_CALL_ADMISSION_TABLE error: {code}"))?
    .ok_or_else(|| "MCP_CALL_ADMISSION_TABLE no matching rule".to_string())?;
    match row.decision {
        McpCallAdmissionDecision::Allow => Ok(()),
        McpCallAdmissionDecision::RejectServerDisabled => {
            Err("MCP server is disabled in configuration".to_string())
        }
        McpCallAdmissionDecision::RejectToolDisabled => {
            Err("MCP tool is disabled by server `disabledTools` policy".to_string())
        }
        McpCallAdmissionDecision::RejectReadonlyRoleMutatingTool => Err(
            "Readonly role may only invoke MCP tools marked `readOnlyHint: true` or listed in `readonlyTools`"
                .to_string(),
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpRoleAccessPolicy {
    Denied,
    DefaultOnConfigured,
    OptInOnly,
}

// @table:decisions object=McpRoleAccessPolicy module=mcp_op
pub const MCP_ROLE_ACCESS_POLICY_TABLE: &[(RoleProfileId, McpRoleAccessPolicy)] = &[
    (RoleProfileId::Ceo, McpRoleAccessPolicy::Denied),
    (RoleProfileId::Explicit, McpRoleAccessPolicy::Denied),
    (RoleProfileId::Implicit, McpRoleAccessPolicy::Denied),
    (RoleProfileId::Memory, McpRoleAccessPolicy::Denied),
    (RoleProfileId::Worker, McpRoleAccessPolicy::DefaultOnConfigured),
    (RoleProfileId::TechMasterRole, McpRoleAccessPolicy::DefaultOnConfigured),
    (RoleProfileId::TechMasterSubagent, McpRoleAccessPolicy::DefaultOnConfigured),
    (RoleProfileId::Patrol, McpRoleAccessPolicy::OptInOnly),
    (RoleProfileId::AuditorRole, McpRoleAccessPolicy::OptInOnly),
    (RoleProfileId::Reviewer, McpRoleAccessPolicy::OptInOnly),
    (RoleProfileId::AuditorSubagent, McpRoleAccessPolicy::OptInOnly),
    (RoleProfileId::DesignAuthor, McpRoleAccessPolicy::OptInOnly),
    (RoleProfileId::DesignReadOnly, McpRoleAccessPolicy::OptInOnly),
];

pub fn resolve_mcp_role_access_policy(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    has_write_scope: bool,
) -> McpRoleAccessPolicy {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, has_write_scope);
    appsdk_table_engine::find_rule(MCP_ROLE_ACCESS_POLICY_TABLE, |r| r.0 == profile)
        .expect("MCP_ROLE_ACCESS_POLICY_TABLE must be disjoint")
        .expect("MCP_ROLE_ACCESS_POLICY_TABLE must cover every RoleProfileId")
        .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTaskScopeAdmissionDecision {
    Allow,
    RejectRoleDisallowed,
    RejectServerNotConfigured,
    RejectNoneEnabledOnTask,
    RejectServerNotSelectedForTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpTaskScopeAdmissionRow {
    pub role_policy: McpRoleAccessPolicy,
    pub has_any_enabled_on_task: Option<bool>,
    pub server_in_allowlist: Option<bool>,
    pub decision: McpTaskScopeAdmissionDecision,
}

// @table:decisions object=McpTaskScopeAdmission module=mcp_op
pub const MCP_TASK_SCOPE_ADMISSION_TABLE: &[McpTaskScopeAdmissionRow] = &[
    McpTaskScopeAdmissionRow {
        role_policy: McpRoleAccessPolicy::Denied,
        has_any_enabled_on_task: None,
        server_in_allowlist: None,
        decision: McpTaskScopeAdmissionDecision::RejectRoleDisallowed,
    },
    McpTaskScopeAdmissionRow {
        role_policy: McpRoleAccessPolicy::DefaultOnConfigured,
        has_any_enabled_on_task: None,
        server_in_allowlist: Some(false),
        decision: McpTaskScopeAdmissionDecision::RejectServerNotConfigured,
    },
    McpTaskScopeAdmissionRow {
        role_policy: McpRoleAccessPolicy::DefaultOnConfigured,
        has_any_enabled_on_task: None,
        server_in_allowlist: Some(true),
        decision: McpTaskScopeAdmissionDecision::Allow,
    },
    McpTaskScopeAdmissionRow {
        role_policy: McpRoleAccessPolicy::OptInOnly,
        has_any_enabled_on_task: Some(false),
        server_in_allowlist: None,
        decision: McpTaskScopeAdmissionDecision::RejectNoneEnabledOnTask,
    },
    McpTaskScopeAdmissionRow {
        role_policy: McpRoleAccessPolicy::OptInOnly,
        has_any_enabled_on_task: Some(true),
        server_in_allowlist: Some(false),
        decision: McpTaskScopeAdmissionDecision::RejectServerNotSelectedForTask,
    },
    McpTaskScopeAdmissionRow {
        role_policy: McpRoleAccessPolicy::OptInOnly,
        has_any_enabled_on_task: Some(true),
        server_in_allowlist: Some(true),
        decision: McpTaskScopeAdmissionDecision::Allow,
    },
];

pub fn normalize_mcp_server_selection(raw: &[String]) -> Vec<String> {
    let uniq: BTreeSet<String> = raw
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    uniq.into_iter().collect()
}

pub fn resolve_effective_mcp_servers_for_role(
    policy: McpRoleAccessPolicy,
    task_enabled: &[String],
    configured_enabled: &[String],
) -> Vec<String> {
    match policy {
        McpRoleAccessPolicy::Denied => Vec::new(),
        McpRoleAccessPolicy::DefaultOnConfigured => {
            let mut merged = Vec::with_capacity(configured_enabled.len() + task_enabled.len());
            merged.extend_from_slice(configured_enabled);
            merged.extend_from_slice(task_enabled);
            normalize_mcp_server_selection(&merged)
        }
        McpRoleAccessPolicy::OptInOnly => normalize_mcp_server_selection(task_enabled),
    }
}

pub fn evaluate_mcp_role_task_scope_admission(
    policy: McpRoleAccessPolicy,
    task_enabled: &[String],
    configured_enabled: &[String],
    server_name: &str,
) -> Result<(), String> {
    let effective = resolve_effective_mcp_servers_for_role(policy, task_enabled, configured_enabled);
    let target = server_name.trim();
    let has_any = !effective.is_empty();
    let in_allowlist = has_any && effective.iter().any(|s| s == target);
    let row = appsdk_table_engine::find_rule(MCP_TASK_SCOPE_ADMISSION_TABLE, |r| {
        r.role_policy == policy
            && r.has_any_enabled_on_task.is_none_or(|exp| exp == has_any)
            && r.server_in_allowlist.is_none_or(|exp| exp == in_allowlist)
    })
    .map_err(|code| format!("MCP_TASK_SCOPE_ADMISSION_TABLE error: {code}"))?
    .ok_or_else(|| "MCP_TASK_SCOPE_ADMISSION_TABLE no matching rule".to_string())?;
    match row.decision {
        McpTaskScopeAdmissionDecision::Allow => Ok(()),
        McpTaskScopeAdmissionDecision::RejectRoleDisallowed => Err(
            "当前角色不开放 MCP 插件（仅执行 Worker 等执行角色可用）。".to_string(),
        ),
        McpTaskScopeAdmissionDecision::RejectServerNotConfigured => Err(format!(
            "MCP 插件 `{target}` 未在当前配置中启用（可用：{}）。",
            if effective.is_empty() {
                "无".to_string()
            } else {
                effective.join(", ")
            }
        )),
        McpTaskScopeAdmissionDecision::RejectNoneEnabledOnTask => Err(
            "当前命令未启用任何 MCP 插件（默认不加载）。请提示用户在输入框下方点击「MCP」勾选要启用的插件后重试。"
                .to_string(),
        ),
        McpTaskScopeAdmissionDecision::RejectServerNotSelectedForTask => Err(format!(
            "MCP 插件 `{target}` 未加入当前命令的启用列表（已启用：{}）。请提示用户在输入框下方「MCP」中勾选后再调用。",
            effective.join(", ")
        )),
    }
}

/// Pure append-only turn header for enabled MCP servers (never injected into static system_prompt).
pub fn format_turn_enabled_mcp_servers_header(entries: &[McpServerCatalogEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mut sorted: Vec<&McpServerCatalogEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let lines: Vec<String> = sorted
        .into_iter()
        .map(|e| match parse_gate::first_non_empty(&[e.description.as_deref()]) {
            Some(desc) => format!("- {} ({}): {}", e.name, e.transport.as_wire_str(), desc),
            None => format!("- {} ({})", e.name, e.transport.as_wire_str()),
        })
        .collect();
    Some(format!(
        "<enabled-mcp-servers>\n以下 MCP 插件已在本次执行中启用（按需用 tool.call(\"mcp.list_tools\", {{\"server\":\"...\"}}) 拉取工具，再用 tool.call(\"mcp.call\", ...) 调用）：\n{}\n</enabled-mcp-servers>",
        lines.join("\n")
    ))
}

// @table:protocols object=McpBuiltinNamespaceRedirect module=mcp_op protocol=mcp_builtin_namespace dir=alias
pub const MCP_BUILTIN_NAMESPACE_REDIRECT_TABLE: &[(&str, &str)] = &[
    ("swarm", "swarm.op(action=\"read\"|\"list\"|\"spawn\"|\"send\"|\"stop\"|\"post\"|\"board\")"),
    ("humanagent", "对应内置原生工具（read_file / write_file / edit_file / exec.op / swarm.op(action=\"read\"|\"list\"|\"spawn\"|\"send\") / task.op(action=\"write_review\"|\"close\") / ledger.op / checkpoint.op）"),
    ("internal-tools", "对应内置原生工具（read_file / edit_file / exec.op / swarm.op(action=\"read\"|\"list\"|\"spawn\"|\"send\") / task.op(action=\"write_review\"|\"close\") / ledger.op / checkpoint.op），不要通过 mcp.call 调用"),
    ("tool", "直接调用原生工具名，不要通过 mcp.call 包装"),
    ("ledger", "ledger.op(action=\"bug_search\"|\"bug_create\"|\"bug_update\"|\"ticket_create\"|\"ticket_resolve\")"),
    ("exec", "exec.op(action=\"run\"|\"remote_run\"|\"status\"|\"cancel\"|\"machines\")"),
    ("fs", "read_file / write_file / edit_file"),
    ("code", "code.op(action=\"query\"|\"search\"|\"symbols\"|\"calls\"|\"value_flow\")"),
    ("task", "task.op(action=\"set_title\"|\"plan\"|\"accept\"|\"reject\"|\"write_review\"|\"close\")"),
    ("checkpoint", "checkpoint.op(action=\"save\"|\"rollback\"|\"load\"|\"read\"|\"tree\"|\"search\")"),
    ("escalate", "escalate.op(action=\"ask_agent\"|\"request_permission\"|\"approve\"|\"reject\"|\"escalate\"|\"inbox\"|\"comm_inbox\")"),
    ("schedule", "schedule.op(action=\"timer\"|\"patrol_status\"|\"patrol_list\"|\"patrol_update\")"),
    ("user", "user.reply / ask.user / user.present"),
    ("edge", "remote.exec / browser.op / file.deliver / qqbot.send"),
];

pub fn lookup_builtin_mcp_namespace_hint(server: &str) -> Option<&'static str> {
    let key = server.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(MCP_BUILTIN_NAMESPACE_REDIRECT_TABLE, |r| r.0 == key)
        .expect("MCP_BUILTIN_NAMESPACE_REDIRECT_TABLE keys must be unique")
        .map(|r| r.1)
}

pub fn is_mcp_permission_error_message(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    err.contains("白名单")
        || err.contains("不允许")
        || lower.contains("readonly")
        || lower.contains("read_only")
        || lower.contains("readonlyhint")
        || lower.contains("denied")
}

pub fn build_mcp_initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "humanagent",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    })
}

pub fn build_mcp_initialized_notification() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    })
}

pub fn build_mcp_tools_list_request(id: u64, cursor: Option<&str>) -> Value {
    let mut params = Map::new();
    if let Some(c) = parse_gate::first_non_empty(&[cursor]) {
        params.insert("cursor".to_string(), Value::String(c.to_string()));
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/list",
        "params": Value::Object(params),
    })
}

pub fn build_mcp_tools_call_request(id: u64, tool: &str, arguments: &Value) -> Value {
    let args = if arguments.is_object() {
        arguments.clone()
    } else {
        json!({})
    };
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": tool,
            "arguments": args,
        }
    })
}

pub fn build_mcp_resources_list_request(id: u64, cursor: Option<&str>) -> Value {
    let mut params = Map::new();
    if let Some(c) = parse_gate::first_non_empty(&[cursor]) {
        params.insert("cursor".to_string(), Value::String(c.to_string()));
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "resources/list",
        "params": Value::Object(params),
    })
}

pub fn build_mcp_resources_read_request(id: u64, uri: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "resources/read",
        "params": { "uri": uri }
    })
}

fn extract_jsonrpc_result_from_value(val: &Value) -> Result<Value, String> {
    if let Some(err) = val.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP JSON-RPC error");
        return Err(format!("MCP JSON-RPC error ({code}): {msg}"));
    }
    Ok(val.get("result").cloned().unwrap_or(Value::Null))
}

pub fn parse_mcp_jsonrpc_response(raw: &str) -> Result<Value, String> {
    let val: Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("invalid MCP JSON-RPC JSON: {e}"))?;
    extract_jsonrpc_result_from_value(&val)
}

/// Parses either a plain JSON-RPC response body or a Streamable HTTP `text/event-stream` body
/// containing `data: {...}` frames, selecting the frame whose `id` matches `expected_id`.
pub fn parse_mcp_sse_jsonrpc_response(body: &str, expected_id: u64) -> Result<Value, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("empty MCP HTTP response body".to_string());
    }
    if trimmed.starts_with('{') {
        return parse_mcp_jsonrpc_response(trimmed);
    }
    let mut last_match: Option<Value> = None;
    let mut data_buf: Vec<&str> = Vec::new();
    for line in body.lines().chain(std::iter::once("")) {
        let l = line.trim_end_matches('\r');
        if let Some(rest) = l.strip_prefix("data:") {
            data_buf.push(rest.trim_start());
        } else if l.is_empty() && !data_buf.is_empty() {
            let payload = data_buf.join("\n");
            data_buf.clear();
            let payload_trim = payload.trim();
            if payload_trim.is_empty() || payload_trim == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(payload_trim) {
                let id_matches = val
                    .get("id")
                    .and_then(Value::as_u64)
                    .is_some_and(|got| got == expected_id);
                if id_matches {
                    return extract_jsonrpc_result_from_value(&val);
                }
                if val.get("result").is_some() || val.get("error").is_some() {
                    last_match = Some(val);
                }
            }
        }
    }
    if let Some(val) = last_match {
        return extract_jsonrpc_result_from_value(&val);
    }
    Err(format!(
        "no matching JSON-RPC response (id={expected_id}) found in MCP SSE body"
    ))
}

/// Recursively sorts JSON object keys into canonical lexicographical order for byte-deterministic output.
pub fn canonicalize_json_value(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, val) in map {
                sorted.insert(k, canonicalize_json_value(val));
            }
            let mut out = Map::with_capacity(sorted.len());
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json_value).collect()),
        other => other,
    }
}

pub fn parse_and_canonicalize_mcp_tools(
    result: &Value,
    disabled_tools: &[String],
) -> Vec<McpToolInfo> {
    let disabled: BTreeSet<&str> = disabled_tools.iter().map(String::as_str).collect();
    let Some(items) = result.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut tools = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        if disabled.contains(name) {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let input_schema = item
            .get("inputSchema")
            .cloned()
            .map(canonicalize_json_value)
            .unwrap_or_else(|| json!({ "type": "object" }));
        let read_only_hint = item
            .get("annotations")
            .and_then(|a| a.get("readOnlyHint"))
            .and_then(Value::as_bool);
        tools.push(McpToolInfo {
            name: name.to_string(),
            description,
            input_schema,
            read_only_hint,
        });
    }
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    tools
}

pub fn parse_and_canonicalize_mcp_resources(result: &Value) -> Vec<McpResourceInfo> {
    let Some(items) = result.get("resources").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut resources = Vec::new();
    for item in items {
        let Some(uri) = item.get("uri").and_then(Value::as_str) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(uri)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mime_type = item
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_string);
        resources.push(McpResourceInfo {
            uri: uri.to_string(),
            name,
            description,
            mime_type,
        });
    }
    resources.sort_by(|a, b| a.uri.cmp(&b.uri));
    resources
}

fn format_mcp_text_content_block(block: &Value) -> Option<String> {
    block
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn format_mcp_resource_content_block(block: &Value) -> Option<String> {
    let res = block.get("resource")?;
    let uri = res.get("uri").and_then(Value::as_str).unwrap_or("");
    Some(
        res.get("text")
            .and_then(Value::as_str)
            .map_or_else(|| format!("[resource {uri}]"), |txt| format!("[resource {uri}]\n{txt}")),
    )
}

fn format_mcp_image_content_block(block: &Value) -> Option<String> {
    let mime = block
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("image/*");
    Some(format!("[image content: {mime}]"))
}

// @table:protocols object=McpContentBlockFormat module=mcp_op
pub const MCP_CONTENT_BLOCK_TABLE: &[(&'static str, fn(&Value) -> Option<String>)] = &[
    ("text", format_mcp_text_content_block),
    ("resource", format_mcp_resource_content_block),
    ("image", format_mcp_image_content_block),
];

pub fn format_mcp_content_block(block: &Value) -> Option<String> {
    let kind = block.get("type").and_then(Value::as_str).unwrap_or("text");
    appsdk_table_engine::find_rule(MCP_CONTENT_BLOCK_TABLE, |row| row.0 == kind)
        .expect("MCP_CONTENT_BLOCK_TABLE block types must be unique")
        .map_or_else(
            || Some(format!("[{kind}] {}", canonicalize_json_value(block.clone()))),
            |rule| (rule.1)(block),
        )
}

pub fn format_mcp_tool_call_result(result: &Value, max_chars: usize) -> (bool, String) {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for block in content {
            if let Some(text) = format_mcp_content_block(block) {
                parts.push(text);
            }
        }
    } else if !result.is_null() {
        parts.push(canonicalize_json_value(result.clone()).to_string());
    }
    let joined = parts.join("\n");
    let capped = if max_chars > 0 && joined.chars().count() > max_chars {
        let prefix: String = joined.chars().take(max_chars).collect();
        format!("{prefix}\n...(truncated)")
    } else {
        joined
    };
    (!is_error, capped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_namespace_redirect_covers_swarm_humanagent_and_internal_tools() {
        let swarm_hint = lookup_builtin_mcp_namespace_hint("swarm").expect("swarm hint");
        assert!(swarm_hint.contains("swarm.op(action=\"read\""));
        let ha_hint = lookup_builtin_mcp_namespace_hint("humanagent").expect("humanagent hint");
        assert!(ha_hint.contains("swarm.op(action=\"read\""));
        assert!(ha_hint.contains("task.op(action=\"write_review\""));
        let it_hint =
            lookup_builtin_mcp_namespace_hint("internal-tools").expect("internal-tools hint");
        assert!(it_hint.contains("swarm.op(action=\"read\""));
        assert!(it_hint.contains("task.op(action=\"write_review\""));
    }
}

