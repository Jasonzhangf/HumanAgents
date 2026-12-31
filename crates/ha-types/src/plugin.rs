//! Canonical ontology types, manifest contracts, rehearsal receipts, registry state,
//! and Sidecar JSON-RPC wire types for HumanAgent RSI dynamic plugins.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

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

/// Canonical lifecycle state for a dynamic plugin slot under `PLUGIN_LIFECYCLE_TRANSITIONS`.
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

/// Canonical Sidecar JSON-RPC protocol version.
pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;
/// Default graceful drain timeout for Sidecar hot-swap (ms).
pub const DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS: u64 = 15_000;
/// Default health handshake timeout for Sidecar startup (ms).
pub const DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS: u64 = 5_000;

/// Standard Sidecar JSON-RPC 2.0 application error codes.
pub const SIDECAR_RPC_ERR_TIMEOUT: i64 = -32001;
pub const SIDECAR_RPC_ERR_DRAINING: i64 = -32002;
pub const SIDECAR_RPC_ERR_REHEARSAL_ISOLATION: i64 = -32003;

fn default_drain_timeout_ms() -> u64 {
    DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS
}

fn default_health_timeout_ms() -> u64 {
    DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS
}

fn default_protocol_version() -> u32 {
    PLUGIN_PROTOCOL_VERSION
}

/// Declarative `plugin.manifest.json` contract for a versioned plugin bundle.
/// Contains zero custom SHA-256 file hashes (forbidden by HumanAgent `AGENTS.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehearsal_smoke_directive: Option<String>,
    /// Required for `EdgeGateway` / external-side-effect plugins (`"loopback_mock"` | `"dry_run_sink"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_channel_rehearsal_mode: Option<String>,
    #[serde(default = "default_drain_timeout_ms")]
    pub drain_timeout_ms: u64,
    #[serde(default = "default_health_timeout_ms")]
    pub health_timeout_ms: u64,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
}

/// Version-bound deterministic rehearsal receipt required prior to plugin promotion.
/// Contains zero custom SHA-256 file hashes (forbidden by HumanAgent `AGENTS.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// Per-plugin lifecycle record persisted inside `~/.humanagent/plugins/state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// Project-scoped routing binding sending one rehearsal project to a candidate version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalProjectRoute {
    pub project_id: String,
    pub plugin_id: String,
    pub candidate_version: String,
    pub created_at_ms: u64,
}

/// Single authoritative persisted state for `~/.humanagent/plugins/state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryState {
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginEntryState>,
    #[serde(default)]
    pub rehearsal_routes: BTreeMap<String, RehearsalProjectRoute>,
    #[serde(default)]
    pub updated_at_ms: u64,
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
}

impl SidecarRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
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
}

/// Unsolicited newline-delimited JSON-RPC 2.0 notification emitted by a Sidecar plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// Canonical payload returned by the Sidecar `plugin.health` handshake RPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarHealthReply {
    pub ok: bool,
    pub plugin_id: String,
    pub version: String,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    #[serde(default)]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Lifecycle status for durable human-gated upgrade requests (`upgrade_inbox.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpgradeInboxStatus {
    #[default]
    PendingApproval,
    Approved,
    InProgress,
    RehearsalPassed,
    Completed,
    Rejected,
}

// @table:protocols id=ha_types.upgrade_inbox_status_wire object=UpgradeInboxStatus direction=inbound protocol=upgrade-inbox-status-wire
const UPGRADE_INBOX_STATUS_WIRE_TABLE: &[(&str, UpgradeInboxStatus)] = &[
    ("pendingApproval", UpgradeInboxStatus::PendingApproval),
    ("pending_approval", UpgradeInboxStatus::PendingApproval),
    ("approved", UpgradeInboxStatus::Approved),
    ("inProgress", UpgradeInboxStatus::InProgress),
    ("in_progress", UpgradeInboxStatus::InProgress),
    ("rehearsalPassed", UpgradeInboxStatus::RehearsalPassed),
    ("rehearsal_passed", UpgradeInboxStatus::RehearsalPassed),
    ("completed", UpgradeInboxStatus::Completed),
    ("rejected", UpgradeInboxStatus::Rejected),
];

impl UpgradeInboxStatus {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_exact(
            UPGRADE_INBOX_STATUS_WIRE_TABLE,
            raw,
            "UPGRADE_INBOX_STATUS_WIRE_TABLE must have unique wire keys",
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Rejected)
    }
}

/// Durable cross-agent upgrade request persisted inside `~/.humanagent/upgrade_inbox.json`.
/// Zero custom SHA-256 hashes (uses normalized deterministic `dedupKey`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeRequestRecord {
    pub request_id: String,
    pub dedup_key: String,
    pub target_plugin: String,
    /// `"low_risk_plugin" | "high_risk_plugin" | "kernel_ota"`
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
    pub status: UpgradeInboxStatus,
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
}

/// Single authoritative persisted state for `~/.humanagent/upgrade_inbox.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeInboxState {
    #[serde(default)]
    pub requests: Vec<UpgradeRequestRecord>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Isolated rehearsal mode wire contract for Sidecar plugins (`HA_PLUGIN_REHEARSAL_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarRehearsalMode {
    LoopbackMock,
    DryRunSink,
}

// @table:protocols id=ha_types.sidecar_rehearsal_mode_wire object=SidecarRehearsalMode direction=inbound protocol=sidecar-rehearsal-mode-wire
pub const SIDECAR_REHEARSAL_MODE_WIRE_TABLE: &[(&str, SidecarRehearsalMode)] = &[
    ("loopback_mock", SidecarRehearsalMode::LoopbackMock),
    ("dry_run_sink", SidecarRehearsalMode::DryRunSink),
];

impl SidecarRehearsalMode {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_exact(
            SIDECAR_REHEARSAL_MODE_WIRE_TABLE,
            raw,
            "SIDECAR_REHEARSAL_MODE_WIRE_TABLE must have unique wire keys",
        )
    }
}

pub fn is_sidecar_rehearsal_mode(raw: &str) -> bool {
    SidecarRehearsalMode::parse_wire(raw).is_some()
}

/// Canonical JSON-RPC method wire contract for `execution_backend` Sidecar plugins (`ha-plugin-agy`, `ha-plugin-pi`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionBackendRpcMethod {
    Describe,
    ResolveBinary,
    ListModels,
    ClearSession,
    InvokeProbe,
}

// @table:protocols id=ha_types.execution_backend_rpc_method object=ExecutionBackendRpcMethod direction=inbound protocol=sidecar-execution-backend-rpc
pub const EXECUTION_BACKEND_RPC_METHOD_TABLE: &[(&str, ExecutionBackendRpcMethod)] = &[
    ("backend.describe", ExecutionBackendRpcMethod::Describe),
    ("backend.resolve_binary", ExecutionBackendRpcMethod::ResolveBinary),
    ("backend.list_models", ExecutionBackendRpcMethod::ListModels),
    ("backend.clear_session", ExecutionBackendRpcMethod::ClearSession),
    ("backend.invoke_probe", ExecutionBackendRpcMethod::InvokeProbe),
];

impl ExecutionBackendRpcMethod {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_exact(
            EXECUTION_BACKEND_RPC_METHOD_TABLE,
            raw,
            "EXECUTION_BACKEND_RPC_METHOD_TABLE must have unique wire keys",
        )
    }
}

/// Canonical JSON-RPC method wire contract for `edge_gateway` Sidecar plugins (`ha-plugin-qqbot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EdgeGatewayRpcMethod {
    Status,
    Send,
}

// @table:protocols id=ha_types.edge_gateway_rpc_method object=EdgeGatewayRpcMethod direction=inbound protocol=sidecar-edge-gateway-rpc
pub const EDGE_GATEWAY_RPC_METHOD_TABLE: &[(&str, EdgeGatewayRpcMethod)] = &[
    ("gateway.status", EdgeGatewayRpcMethod::Status),
    ("gateway.send", EdgeGatewayRpcMethod::Send),
];

impl EdgeGatewayRpcMethod {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_exact(
            EDGE_GATEWAY_RPC_METHOD_TABLE,
            raw,
            "EDGE_GATEWAY_RPC_METHOD_TABLE must have unique wire keys",
        )
    }
}

// @table:protocols id=ha_types.dry_run_trace_journal_kind object=DryRunTraceJournalKind direction=inbound protocol=dry-run-trace-journal-kind
pub const DRY_RUN_TRACE_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("tool.result", true),
    ("turn.ended", true),
    ("turn.failed", true),
];

/// Returns `true` when a shadow dry-run journal entry kind belongs in the extracted `toolTrace`.
pub fn is_dry_run_trace_journal_kind(kind: &str) -> bool {
    crate::table_match::find_alias_exact(
        DRY_RUN_TRACE_JOURNAL_KIND_TABLE,
        kind,
        "DRY_RUN_TRACE_JOURNAL_KIND_TABLE must have unique wire keys",
    )
    .unwrap_or(false)
}

// @table:protocols id=ha_types.patrol_builtin_resource_script_wire object=PatrolBuiltinResourceScript direction=inbound protocol=patrol-builtin-resource-script-wire
pub const PATROL_BUILTIN_RESOURCE_SCRIPT_WIRE_TABLE: &[(&str, bool)] = &[
    ("builtin:host-cluster-health", true),
    ("builtin:global-resource-check", true),
];

/// Returns `true` when a patrol `scriptCommand` names the built-in zero-token host/cluster health probe.
pub fn is_builtin_host_cluster_health_script(raw: &str) -> bool {
    crate::table_match::find_alias_exact(
        PATROL_BUILTIN_RESOURCE_SCRIPT_WIRE_TABLE,
        raw.trim(),
        "PATROL_BUILTIN_RESOURCE_SCRIPT_WIRE_TABLE must have unique wire keys",
    )
    .unwrap_or(false)
}

// @table:protocols id=ha_types.patrol_failed_last_status_wire object=PatrolFailedLastStatus direction=inbound protocol=patrol-failed-last-status-wire
pub const PATROL_FAILED_LAST_STATUS_WIRE_TABLE: &[(&str, bool)] = &[
    ("failed", true),
    ("degraded", true),
];

/// Returns `true` when a persisted `PatrolJob::last_status` wire label indicates failure/degradation.
pub fn is_patrol_failed_last_status(raw: &str) -> bool {
    crate::table_match::find_alias_exact(
        PATROL_FAILED_LAST_STATUS_WIRE_TABLE,
        raw,
        "PATROL_FAILED_LAST_STATUS_WIRE_TABLE must have unique wire keys",
    )
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        is_file_mutation_tool_wire, is_human_origin_input_source, is_shell_verification_tool_wire,
        ApprovalResolution,
    };

    #[test]
    fn wave2_batch1_wire_tables() {
        assert!(is_sidecar_rehearsal_mode("loopback_mock"));
        assert!(is_sidecar_rehearsal_mode("dry_run_sink"));
        assert!(!is_sidecar_rehearsal_mode("production"));

        assert_eq!(
            ExecutionBackendRpcMethod::parse_wire("backend.describe"),
            Some(ExecutionBackendRpcMethod::Describe)
        );
        assert_eq!(
            ExecutionBackendRpcMethod::parse_wire("backend.resolve_binary"),
            Some(ExecutionBackendRpcMethod::ResolveBinary)
        );
        assert_eq!(
            ExecutionBackendRpcMethod::parse_wire("backend.list_models"),
            Some(ExecutionBackendRpcMethod::ListModels)
        );
        assert_eq!(
            ExecutionBackendRpcMethod::parse_wire("backend.clear_session"),
            Some(ExecutionBackendRpcMethod::ClearSession)
        );
        assert_eq!(
            ExecutionBackendRpcMethod::parse_wire("backend.invoke_probe"),
            Some(ExecutionBackendRpcMethod::InvokeProbe)
        );
        assert_eq!(ExecutionBackendRpcMethod::parse_wire("backend.unknown"), None);

        assert_eq!(
            EdgeGatewayRpcMethod::parse_wire("gateway.status"),
            Some(EdgeGatewayRpcMethod::Status)
        );
        assert_eq!(
            EdgeGatewayRpcMethod::parse_wire("gateway.send"),
            Some(EdgeGatewayRpcMethod::Send)
        );
        assert_eq!(EdgeGatewayRpcMethod::parse_wire("gateway.noop"), None);

        assert!(is_dry_run_trace_journal_kind("tool.result"));
        assert!(is_dry_run_trace_journal_kind("turn.ended"));
        assert!(is_dry_run_trace_journal_kind("turn.failed"));
        assert!(!is_dry_run_trace_journal_kind("model.text"));

        assert!(is_builtin_host_cluster_health_script("builtin:host-cluster-health"));
        assert!(is_builtin_host_cluster_health_script(" builtin:global-resource-check "));
        assert!(!is_builtin_host_cluster_health_script("echo ok"));

        assert!(is_patrol_failed_last_status("failed"));
        assert!(is_patrol_failed_last_status("degraded"));
        assert!(!is_patrol_failed_last_status("ok"));

        assert_eq!(
            ApprovalResolution::parse_wire("approved"),
            Some(ApprovalResolution::Approved)
        );
        assert_eq!(
            ApprovalResolution::parse_wire("approve"),
            Some(ApprovalResolution::Approved)
        );
        assert_eq!(
            ApprovalResolution::parse_wire("rejected"),
            Some(ApprovalResolution::Rejected)
        );
        assert_eq!(
            ApprovalResolution::parse_wire("reject"),
            Some(ApprovalResolution::Rejected)
        );
        assert_eq!(ApprovalResolution::parse_wire("maybe"), None);

        for src in ["user", "human", "steer", "answer", "chat_reuse"] {
            assert!(is_human_origin_input_source(src));
        }
        assert!(!is_human_origin_input_source("managed_exec"));

        for tool in ["exec_command", "run_command", "shell", "remote.exec", "bash"] {
            assert!(is_shell_verification_tool_wire(tool));
        }
        assert!(!is_shell_verification_tool_wire("read_file"));

        for tool in ["edit_file", "write_file", "file.write", "file.edit", "apply_patch"] {
            assert!(is_file_mutation_tool_wire(tool));
        }
        assert!(!is_file_mutation_tool_wire("read_file"));
    }
}
