//! Shared MCP (Model Context Protocol) domain types and deterministic config fingerprint helper.
//!
//! Strict KV-cache invariant: `McpServerCatalogEntry` contains ONLY static identity fields
//! (`name`, `transport`, `scope`, optional static `description`). Runtime state (connection,
//! tool counts, `tools/list` output, errors, PIDs, ports, timestamps) is strictly segregated
//! into `McpServerRuntimeStatus` and never enters static system prompts.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    #[serde(alias = "stdio")]
    Stdio,
    #[serde(alias = "http", alias = "sse", alias = "streamable-http")]
    StreamableHttp,
}

impl McpTransportKind {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::StreamableHttp => "streamable_http",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerScope {
    Workspace,
    #[serde(alias = "humanagent")]
    HumanAgent,
    External,
}

impl McpServerScope {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::HumanAgent => "humanagent",
            Self::External => "external",
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<McpTransportKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, alias = "env_vars", skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        alias = "startup_timeout_sec",
        alias = "startup_timeout_secs",
        skip_serializing_if = "Option::is_none"
    )]
    pub startup_timeout_secs: Option<u64>,
    #[serde(
        default,
        alias = "tool_timeout_sec",
        alias = "tool_timeout_secs",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_timeout_secs: Option<u64>,
    #[serde(default, alias = "readonly_tools", skip_serializing_if = "Vec::is_empty")]
    pub readonly_tools: Vec<String>,
    #[serde(default, alias = "disabled_tools", skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self { transport: None, command: None, args: Vec::new(), cwd: None, env: BTreeMap::new(), env_vars: Vec::new(), url: None, headers: BTreeMap::new(), enabled: true, disabled: None, description: None, startup_timeout_secs: None, tool_timeout_secs: None, readonly_tools: Vec::new(), disabled_tools: Vec::new(), }
    }
}

impl McpServerConfig {
    pub fn effective_enabled(&self) -> bool {
        if self.disabled == Some(true) {
            false
        } else {
            self.enabled
        }
    }

    pub fn resolved_description(&self) -> Option<String> {
        self.description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedMcpServerConfig {
    pub name: String,
    pub scope: McpServerScope,
    pub source_path: String,
    pub transport: McpTransportKind,
    pub config: McpServerConfig,
    pub effective_enabled: bool,
}

/// Strictly static server catalog entry allowed in the KV-cached static system prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCatalogEntry {
    pub name: String,
    pub transport: McpTransportKind,
    pub scope: McpServerScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceInfo {
    pub uri: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// Live runtime status (never serialized into static system prompts; secret env/header values redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerRuntimeStatus {
    pub name: String,
    pub scope: McpServerScope,
    pub transport: McpTransportKind,
    pub enabled: bool,
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tool_count: Option<usize>,
    #[serde(default)]
    pub supports_events: bool,
    #[serde(default)]
    pub events_list_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_event_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_keys: Vec<String>,
}

/// SEP-3415 (`io.modelcontextprotocol/events`) runtime capability summary.
/// Strictly segregated from `McpServerCatalogEntry` to preserve static KV-cache prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCapabilitiesSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(default)]
    pub supports_events: bool,
    #[serde(default)]
    pub events_list_changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpEventDeliveryMode {
    Push,
    Poll,
    Webhook,
}

// @table:protocols id=ha_types.mcp_event_delivery_mode_wire object=McpEventDeliveryMode direction=inbound
const MCP_EVENT_DELIVERY_MODE_WIRE_TABLE: &[(&str, McpEventDeliveryMode)] = &[
    ("push", McpEventDeliveryMode::Push),
    ("stream", McpEventDeliveryMode::Push),
    ("poll", McpEventDeliveryMode::Poll),
    ("webhook", McpEventDeliveryMode::Webhook),
];

impl McpEventDeliveryMode {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::Poll => "poll",
            Self::Webhook => "webhook",
        }
    }

    pub fn from_wire_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        appsdk_table_engine::find_rule(MCP_EVENT_DELIVERY_MODE_WIRE_TABLE, |(alias, _)| {
            alias.eq_ignore_ascii_case(trimmed)
        })
        .expect("MCP_EVENT_DELIVERY_MODE_WIRE_TABLE must have unique aliases")
        .map(|&(_, mode)| mode)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpEventSubscriptionStatus {
    Connecting,
    Active,
    Reconnecting,
    Paused,
    Terminated,
    Error,
}

impl McpEventSubscriptionStatus {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Active => "active",
            Self::Reconnecting => "reconnecting",
            Self::Paused => "paused",
            Self::Terminated => "terminated",
            Self::Error => "error",
        }
    }

    pub fn should_restore_on_boot(self) -> bool {
        matches!(self, Self::Connecting | Self::Active | Self::Reconnecting)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub delivery: Vec<McpEventDeliveryMode>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub payload_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventOccurrence {
    pub event_id: String,
    pub name: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Persisted MCP event subscription record stored in `<data_root>/mcp-event-subscriptions.json`.
/// Never serialize this directly over HTTP; always convert to redacted `McpEventSubscriptionView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventSubscription {
    pub subscription_id: String,
    pub server: String,
    pub event_name: String,
    #[serde(default)]
    pub arguments: Value,
    pub project_id: String,
    pub target_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    pub delivery_mode: McpEventDeliveryMode,
    pub status: McpEventSubscriptionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_ms: Option<u64>,
    #[serde(default)]
    pub recent_event_ids: Vec<String>,
    #[serde(default)]
    pub delivered_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Public redacted API representation of `McpEventSubscription` (zero raw `webhook_secret`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventSubscriptionView {
    pub subscription_id: String,
    pub server: String,
    pub event_name: String,
    pub arguments: Value,
    pub project_id: String,
    pub target_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    pub delivery_mode: McpEventDeliveryMode,
    pub status: McpEventSubscriptionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    pub has_webhook_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_ms: Option<u64>,
    pub delivered_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&McpEventSubscription> for McpEventSubscriptionView {
    fn from(sub: &McpEventSubscription) -> Self {
        Self {
            subscription_id: sub.subscription_id.clone(),
            server: sub.server.clone(),
            event_name: sub.event_name.clone(),
            arguments: sub.arguments.clone(),
            project_id: sub.project_id.clone(),
            target_agent_key: sub.target_agent_key.clone(),
            workspace_cwd: sub.workspace_cwd.clone(),
            delivery_mode: sub.delivery_mode,
            status: sub.status,
            cursor: sub.cursor.clone(),
            truncated: sub.truncated,
            callback_url: sub.callback_url.clone(),
            has_webhook_secret: sub
                .webhook_secret
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            refresh_before: sub.refresh_before.clone(),
            ttl_ms: sub.ttl_ms,
            poll_interval_ms: sub.poll_interval_ms,
            delivered_count: sub.delivered_count,
            last_event_id: sub.last_event_id.clone(),
            last_event_at: sub.last_event_at.clone(),
            last_error: sub.last_error.clone(),
            created_at: sub.created_at.clone(),
            updated_at: sub.updated_at.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpExternalCandidate {
    pub name: String,
    pub source_kind: String,
    pub source_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<McpTransportKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub already_configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpScanSourceSummary {
    pub kind: String,
    pub label: String,
    pub path: String,
    pub exists: bool,
    pub count: usize,
}


