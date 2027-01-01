//! Pure zero-I/O JSON-RPC 2.0 wire types, dynamic plugin lifecycle contracts,
//! upgrade inbox records, and Cordis-style structured fiber metadata.
//!
//! All persisted and wire structs preserve unknown fields via
//! `#[serde(flatten)] pub extra: BTreeMap<String, Value>` for 100% `~/.humanagent` compatibility.

use crate::compat::CompatManifest;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Canonical Sidecar JSON-RPC protocol version.
pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;
/// Default graceful drain timeout for Sidecar hot-swap (ms).
pub const DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS: u64 = 15_000;
/// Default health handshake timeout for Sidecar startup (ms).
pub const DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS: u64 = 5_000;

/// Standard JSON-RPC 2.0 and Sidecar application error codes.
pub const JSONRPC_ERR_PARSE: i64 = -32700;
pub const JSONRPC_ERR_INVALID_REQUEST: i64 = -32600;
pub const JSONRPC_ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const JSONRPC_ERR_INVALID_PARAMS: i64 = -32602;
pub const JSONRPC_ERR_INTERNAL: i64 = -32603;
pub const SIDECAR_RPC_ERR_TIMEOUT: i64 = -32001;
pub const SIDECAR_RPC_ERR_DRAINING: i64 = -32002;
pub const SIDECAR_RPC_ERR_REHEARSAL_ISOLATION: i64 = -32003;
pub const SIDECAR_RPC_ERR_INCOMPATIBLE_VERSION: i64 = -32004;

fn default_drain_timeout_ms() -> u64 {
    DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS
}

fn default_health_timeout_ms() -> u64 {
    DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS
}

fn default_protocol_version() -> u32 {
    PLUGIN_PROTOCOL_VERSION
}

/// Supported dynamic plugin classes managed by the unified plugin host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    ExecutionBackend,
    EdgeGateway,
    Tool,
    Skill,
    Prompt,
    WasmOperator,
    Patrol,
}

/// Risk classification governing promotion authority and human approval gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRiskTier {
    Low,
    Medium,
    High,
    Kernel,
}

/// Runtime loading transport used to isolate and execute a plugin version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTransport {
    SidecarUds,
    SidecarStdio,
    DeclarativeBundle,
    WasmSandbox,
}

/// Canonical lifecycle state for a dynamic plugin slot under `@table:transitions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLifecycleStatus {
    #[default]
    Staged,
    Rehearsing,
    ReadyToPromote,
    Draining,
    Observing,
    Lkg,
    RolledBack,
    Quarantined,
}

/// Declarative `plugin.manifest.json` contract for a versioned plugin bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub plugin_id: String,
    pub version: String,
    pub kind: PluginKind,
    pub risk_tier: PluginRiskTier,
    pub transport: PluginTransport,
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub compat: CompatManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehearsal_smoke_directive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_channel_rehearsal_mode: Option<String>,
    #[serde(default = "default_drain_timeout_ms")]
    pub drain_timeout_ms: u64,
    #[serde(default = "default_health_timeout_ms")]
    pub health_timeout_ms: u64,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Version-bound deterministic rehearsal receipt required prior to plugin promotion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalReceipt {
    pub receipt_id: String,
    pub plugin_id: String,
    pub version: String,
    pub rehearsal_project_id: String,
    pub rehearsal_task_id: String,
    pub deterministic_checks_passed: bool,
    pub e2e_task_passed: bool,
    pub crash_count: u32,
    pub error_count: u32,
    pub latency_p95_ms: u64,
    pub verified_at_ms: u64,
    pub summary: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Per-plugin lifecycle record persisted inside `~/.humanagent/plugins/state.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntryState {
    pub plugin_id: String,
    pub kind: PluginKind,
    pub risk_tier: PluginRiskTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lkg_version: Option<String>,
    #[serde(default)]
    pub staged_versions: Vec<String>,
    pub status: PluginLifecycleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_started_ms: Option<u64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_receipt: Option<RehearsalReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draining_version: Option<String>,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Project-scoped routing binding sending one rehearsal project to a candidate version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalProjectRoute {
    pub project_id: String,
    pub plugin_id: String,
    pub candidate_version: String,
    pub created_at_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Single authoritative persisted state for `~/.humanagent/plugins/state.json`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryState {
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginEntryState>,
    #[serde(default)]
    pub rehearsal_routes: BTreeMap<String, RehearsalProjectRoute>,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Newline-delimited JSON-RPC 2.0 request sent to a Sidecar plugin process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SidecarRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
            extra: BTreeMap::new(),
        }
    }
}

/// Structured JSON-RPC 2.0 error payload returned by a Sidecar plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Newline-delimited JSON-RPC 2.0 response received from a Sidecar plugin process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SidecarRpcError>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SidecarRpcResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
            extra: BTreeMap::new(),
        }
    }

    pub fn err(id: u64, code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(SidecarRpcError {
                code,
                message: message.into(),
                data,
                extra: BTreeMap::new(),
            }),
            extra: BTreeMap::new(),
        }
    }
}

/// Unsolicited newline-delimited JSON-RPC 2.0 notification emitted by a Sidecar plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Canonical payload returned by the Sidecar `plugin.health` handshake RPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarHealthReply {
    pub ok: bool,
    pub plugin_id: String,
    pub version: String,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub draining: bool,
    #[serde(default)]
    pub in_flight: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Lifecycle status for durable human-gated upgrade requests (`upgrade_inbox.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpgradeStatus {
    #[default]
    PendingApproval,
    Approved,
    InProgress,
    RehearsalPassed,
    Completed,
    Rejected,
}

/// Durable cross-agent upgrade request persisted inside `~/.humanagent/upgrade_inbox.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeInboxEntry {
    pub request_id: String,
    pub dedup_key: String,
    pub target_plugin: String,
    pub category: String,
    pub summary: String,
    pub desired_capability: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub reporters: Vec<String>,
    pub report_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_summary: Option<String>,
    pub status: UpgradeStatus,
    #[serde(default)]
    pub auto_promote_low_risk: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehearsal_receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject_reason: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Single authoritative persisted state for `~/.humanagent/upgrade_inbox.json`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeInboxState {
    #[serde(default)]
    pub requests: Vec<UpgradeInboxEntry>,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Cordis-style structured concurrency fiber lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CordisFiberStatus {
    #[default]
    Pending,
    Active,
    Draining,
    Disposed,
    Failed,
}

/// Cordis-style structured concurrency scope classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CordisScopeKind {
    KernelRoot,
    PluginSlot,
    RehearsalSandbox,
    TaskTurn,
    EdgeSession,
}

/// Pure serializable descriptor of a Cordis fiber tracked by the runtime/plugin host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CordisFiberSnapshot {
    pub fiber_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_fiber_id: Option<String>,
    pub scope_kind: CordisScopeKind,
    pub owner_id: String,
    pub status: CordisFiberStatus,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Pure metadata declared by every Sidecar plugin handler (zero I/O).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarHandlerMeta {
    pub plugin_id: String,
    pub version: String,
    pub kind: PluginKind,
    pub risk_tier: PluginRiskTier,
    pub compat: CompatManifest,
    pub methods: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
