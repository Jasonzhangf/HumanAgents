//! Provider pool, `~/.humanagent/config.toml`, `~/.rcc`, model wire protocol,
//! idempotency, managed exec, inbox, cluster, vault, learned permissions,
//! chat session ledger, UI status projection, patrol job, and MCP configuration contracts.
//!
//! Strictly zero I/O (`std::fs`/`tokio`/`reqwest` absent). Every persisted and wire
//! struct preserves unknown fields via `#[serde(flatten)] pub extra: BTreeMap<String, Value>`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 262_144;
pub const DEFAULT_COMPACT_THRESHOLD_PERCENT: usize = 75;
pub const DEFAULT_FIRST_RESPONSE_TIMEOUT_MS: u64 = 90_000;
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 32_768;

fn default_true() -> bool {
    true
}

fn default_first_response_timeout_ms() -> u64 {
    DEFAULT_FIRST_RESPONSE_TIMEOUT_MS
}

fn default_max_output_tokens() -> u64 {
    DEFAULT_MAX_OUTPUT_TOKENS
}

fn default_context_window_tokens() -> usize {
    DEFAULT_CONTEXT_WINDOW_TOKENS
}

fn default_compact_threshold_percent() -> usize {
    DEFAULT_COMPACT_THRESHOLD_PERCENT
}

fn default_patrol_timezone() -> String {
    "Asia/Shanghai".to_string()
}

/// One configured model/CLI backend entry in `~/.humanagent/config.toml` (`[provider_pool.<id>]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPoolEntry {
    pub id: String,
    /// `"http" | "codex-oauth" | "agy" | "pi"`
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default = "default_first_response_timeout_ms")]
    pub first_response_timeout_ms: u64,
    #[serde(default = "default_max_output_tokens")]
    pub max_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_prompt_cache_key: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_retention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic_cache_ttl: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Per-role default provider/model and failover chain in `~/.humanagent/config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentDefaultConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover_strategy: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Project-scoped provider/model overrides in `~/.humanagent/config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectProviderOverrideConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_failover_strategy: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Parsed representation of `~/.humanagent/config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelConfigFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_model_id: Option<String>,
    #[serde(default = "default_context_window_tokens")]
    pub context_window_tokens: usize,
    #[serde(default = "default_compact_threshold_percent")]
    pub compact_threshold_percent: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_fallback_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_pool: BTreeMap<String, ProviderPoolEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_max_inflight: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_provider_overrides: BTreeMap<String, ProjectProviderOverrideConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playground_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advertise_url: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for KernelConfigFile {
    fn default() -> Self {
        Self {
            host: None,
            port: None,
            provider_mode: None,
            default_provider_id: None,
            default_model_id: None,
            default_fallback_provider_id: None,
            default_fallback_model_id: None,
            context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            compact_threshold_percent: DEFAULT_COMPACT_THRESHOLD_PERCENT,
            global_fallback_providers: Vec::new(),
            provider_pool: BTreeMap::new(),
            provider_max_inflight: BTreeMap::new(),
            subagent_defaults: BTreeMap::new(),
            project_provider_overrides: BTreeMap::new(),
            playground_dir: None,
            ceo_url: None,
            advertise_url: None,
            extra: BTreeMap::new(),
        }
    }
}

/// One provider entry read from read-only `~/.rcc` configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RccProviderEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Read-only `~/.rcc` provider source configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RccConfigFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, RccProviderEntry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Role of a message in a model conversation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

/// Optional base64/path image attachment carried on a single `ModelMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAttachment {
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One tool invocation emitted by an LLM backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// JSON-schema definition of one model-callable tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One turn message exchanged with an execution backend plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMessage {
    pub role: MessageRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ModelToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Token usage counters returned on model completion.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Streamed model output event wire contract (`ModelEvent` compatible).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelStreamEvent {
    FirstToken,
    ReasoningDelta {
        delta: String,
    },
    TextDelta {
        delta: String,
    },
    ToolCall {
        call: ModelToolCall,
    },
    Completed {
        text: String,
        #[serde(default, rename = "toolCalls")]
        tool_calls: Vec<ModelToolCall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<ModelUsage>,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "finishReason")]
        finish_reason: Option<String>,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
}

/// Persisted WAL deduplication record for high-risk external side-effect tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolIdempotencyRecord {
    pub tool_call_id: String,
    pub task_id: String,
    pub tool_name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted record in `~/.humanagent/managed-exec-jobs.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedExecJob {
    pub job_id: String,
    pub task_id: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted message in `~/.humanagent/agent-inbox.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInboxMessage {
    pub item_id: String,
    pub to_agent_key: String,
    pub from_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub body: String,
    #[serde(default)]
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Cluster membership and active-CEO status persisted in `~/.humanagent/cluster-state.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterStatusRecord {
    pub local_node_id: String,
    pub role: String,
    #[serde(default)]
    pub lease_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_ceo_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "deserialize_peers_vec_or_map")]
    pub peers: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn deserialize_peers_vec_or_map<'de, D>(deserializer: D) -> Result<Vec<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Value::deserialize(deserializer)?;
    match val {
        Value::Array(arr) => Ok(arr),
        Value::Object(map) => Ok(map
            .into_iter()
            .map(|(k, mut v)| {
                if let Some(obj) = v.as_object_mut() {
                    obj.entry("nodeId".to_string()).or_insert_with(|| Value::String(k));
                }
                v
            })
            .collect()),
        Value::Null => Ok(Vec::new()),
        other => Err(serde::de::Error::custom(format!(
            "expected peers array or map, got {other}"
        ))),
    }
}

/// Machine vault secret entry persisted in `~/.humanagent/security/machine-vault.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultSecretEntry {
    pub device_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sudo_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_secret: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_secrets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearnedPermissionStatus {
    #[default]
    Candidate,
    Active,
    Revoked,
}

/// Learned permission entry persisted in `~/.humanagent/learned-permissions.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedPermissionEntry {
    pub key: String,
    pub project_id: String,
    pub confirm_class: String,
    pub canonical_target_prefix: String,
    pub status: LearnedPermissionStatus,
    #[serde(default)]
    pub consecutive_approvals: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_by: Option<String>,
    #[serde(default)]
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_reason: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One multi-session chat record inside `~/.humanagent/sessions/chat-sessions.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionRecord {
    pub session_id: String,
    pub agent_key: String,
    pub project_id: String,
    pub role: String,
    pub is_main: bool,
    pub is_sub_session: bool,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_preview: Option<String>,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub archived: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Authoritative multi-session ledger persisted in `~/.humanagent/sessions/chat-sessions.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionLedger {
    #[serde(default)]
    pub sessions: BTreeMap<String, ChatSessionRecord>,
    #[serde(default)]
    pub last_active_by_agent: BTreeMap<String, String>,
    #[serde(default)]
    pub external_ingress_by_agent: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Authoritative UI status projection returned by `/api/liveness` and `/api/state/snapshot`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStatusProjection {
    pub tasks_version: u64,
    pub boot_ready: bool,
    pub active_task_count: usize,
    pub queued_task_count: usize,
    pub waiting_human_count: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolScheduleKind {
    #[default]
    Interval,
    Daily,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSchedule {
    pub kind: PatrolScheduleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_of_day: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weekdays: Vec<u8>,
    #[serde(default = "default_patrol_timezone")]
    pub timezone: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted patrol job in `~/.humanagent/patrol-jobs.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolJobRecord {
    pub id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_project_ids: Vec<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub check_prompt: String,
    pub schedule: PatrolSchedule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_timeout_secs: Option<u64>,
    #[serde(default)]
    pub deliver_to_agent_key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted MCP server declaration in `~/.humanagent/mcp-servers.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted MCP event subscription in `~/.humanagent/mcp-event-subscriptions.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub delivery_mode: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_ms: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One queued user message persisted inside an agent's `chat-queues.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedChatItem {
    pub item_id: String,
    pub agent_key: String,
    pub session_id: String,
    pub message: String,
    pub created_at_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_status_record_accepts_legacy_peers_map_and_array() {
        let map_json = r#"{"localNodeId":"mac-studio","role":"active_ceo","leaseEpoch":1,"syncVersion":9,"peers":{"coder2":{"endpointUrl":"http://100.77.236.86:10086"},"hk-vps":{"nodeId":"hk-vps","endpointUrl":"http://100.96.89.87:10086"}}}"#;
        let rec: ClusterStatusRecord = serde_json::from_str(map_json).expect("map parse");
        assert_eq!(rec.local_node_id, "mac-studio");
        assert_eq!(rec.peers.len(), 2);
        assert!(rec.peers.iter().any(|p| p["nodeId"] == "coder2"));
        assert!(rec.peers.iter().any(|p| p["nodeId"] == "hk-vps"));

        let arr_json = r#"{"localNodeId":"mac-studio","role":"active_ceo","peers":[{"nodeId":"n1"}]}"#;
        let rec2: ClusterStatusRecord = serde_json::from_str(arr_json).expect("arr parse");
        assert_eq!(rec2.peers.len(), 1);
        assert_eq!(rec2.peers[0]["nodeId"], "n1");
    }
}
