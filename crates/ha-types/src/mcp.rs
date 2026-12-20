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
        Self {
            transport: None,
            command: None,
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            env_vars: Vec::new(),
            url: None,
            headers: BTreeMap::new(),
            enabled: true,
            disabled: None,
            description: None,
            startup_timeout_secs: None,
            tool_timeout_secs: None,
            readonly_tools: Vec::new(),
            disabled_tools: Vec::new(),
        }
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
    pub config_fingerprint: String,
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

/// Deterministic FNV-1a 64-bit fingerprint over canonical sorted MCP server config fields.
pub fn compute_mcp_config_fingerprint(
    name: &str,
    transport: McpTransportKind,
    cfg: &McpServerConfig,
) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let feed = |state: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *state ^= b as u64;
            *state = state.wrapping_mul(0x0100_0000_01b3);
        }
        *state ^= 0xff;
        *state = state.wrapping_mul(0x0100_0000_01b3);
    };
    feed(&mut h, name.as_bytes());
    feed(&mut h, transport.as_wire_str().as_bytes());
    feed(&mut h, cfg.command.as_deref().unwrap_or("").as_bytes());
    for a in &cfg.args {
        feed(&mut h, a.as_bytes());
    }
    feed(&mut h, cfg.cwd.as_deref().unwrap_or("").as_bytes());
    for (k, v) in &cfg.env {
        feed(&mut h, k.as_bytes());
        feed(&mut h, v.as_bytes());
    }
    let mut env_vars = cfg.env_vars.clone();
    env_vars.sort();
    for ev in &env_vars {
        feed(&mut h, ev.as_bytes());
    }
    feed(&mut h, cfg.url.as_deref().unwrap_or("").as_bytes());
    for (k, v) in &cfg.headers {
        feed(&mut h, k.as_bytes());
        feed(&mut h, v.as_bytes());
    }
    feed(&mut h, if cfg.effective_enabled() { b"1" } else { b"0" });
    feed(
        &mut h,
        &cfg.startup_timeout_secs.unwrap_or(0).to_le_bytes(),
    );
    feed(&mut h, &cfg.tool_timeout_secs.unwrap_or(0).to_le_bytes());
    let mut ro = cfg.readonly_tools.clone();
    ro.sort();
    for t in &ro {
        feed(&mut h, t.as_bytes());
    }
    let mut dis = cfg.disabled_tools.clone();
    dis.sort();
    for t in &dis {
        feed(&mut h, t.as_bytes());
    }
    format!("mcp-fnv1a-{h:016x}")
}
