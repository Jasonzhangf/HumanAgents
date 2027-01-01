//! Unified Single-Source State & Action Reducer (`UiV2AppStore`) for HumanAgent UI V2 (`/v2/`).
//!
//! Coordinates all Tier-0 Shared Base Operators (`O01`..`O12`) and `live_sync` so all 7 Tier-2
//! Composite Surface Chips (`C1`..`C7`) render deterministically from one typed state snapshot.

use crate::icons::DotSemantic;
use crate::live_sync;
use crate::micro_chips::{
    DiscoveredHostNode, McpCandidateRow, McpServerRow, PresentItem, ProviderModelViewState,
    ToolTraceItem,
};
#[cfg(not(target_arch = "wasm32"))]
#[cfg(test)]
use crate::ops::SseMergeOutcome;
use crate::ops::{
    aggregate_ceo_pulse, is_task_currently_active, resolve_role_display_label,
    resolve_role_display_row, resolve_ui_v2_route, severity_priority_rank, BatchSelection,
    BridgeCommand, ClientBootstrap, ClientConnectionState, DomPatch, DrawerKind, DrawerSheetState,
    FoldSet, HostHttpEffect, PrimaryScene, PrioritizedCandidate, RemoteAuthIssueKind, RouteTarget,
    ScrollAnchorDecision, ScrollAnchorState, ScrollViewportMetrics, SettingsLayer, SseDeltaStore,
};
use ha_types::{TaskSnapshot, TaskStatus};
#[cfg(not(target_arch = "wasm32"))]
#[cfg(test)]
use ha_types::{ReviewReceipt, SubagentRole, TaskCategory};
use std::collections::{BTreeMap, BTreeSet};
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionEntry {
    pub key: String,
    pub role: String,
    pub name: String,
    pub project_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionSummary {
    pub session_id: String,
    pub title: String,
    pub is_main: bool,
    pub is_sub_session: bool,
    pub has_live_task: bool,
    pub accepts_external_ingress: bool,
    pub last_message_preview: String,
    pub updated_at: String,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingIngressTransfer {
    pub agent_key: String,
    pub target_session_id: String,
    pub target_title: String,
    pub current_ingress_session_id: String,
    pub current_ingress_title: String,
    pub pending_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntryRow {
    pub id: String,
    pub name: String,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceProjectEntry {
    pub id: String,
    pub name: String,
    pub raw_name: String,
    pub workspace_id: String,
    pub workspace_group: String,
    pub host_id: String,
    pub cwd: String,
    pub pinned: bool,
    pub paused: bool,
    pub high_concurrency: bool,
    pub max_concurrency: u32,
    pub berserk_mode: bool,
    pub auto_dispatch_bugs_enabled: bool,
    pub auto_dispatch_idle_threshold: u32,
    pub auto_dispatch_cooldown_secs: u64,
    pub running_count: u32,
    pub alert_count: u32,
    pub explicit_agent_key: String,
    pub is_self_source: bool,
    pub agents: Vec<AgentSessionEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserCard {
    pub question: String,
    pub options: Vec<String>,
    pub resolved_choice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationTurnEntry {
    pub turn_id: String,
    pub seq: Option<u64>,
    pub user_prompt: String,
    pub timestamp_label: String,
    pub tool_traces: Vec<ToolTraceItem>,
    pub assistant_markdown: String,
    pub deliverables: Vec<PresentItem>,
    pub pending_ask: Option<AskUserCard>,
    /// `Some(outcome)` only for real task-conclusion chat records (`isTaskConclusion=true`);
    /// plain progress/assistant replies keep `None` so they never render conclusion chrome.
    pub conclusion_outcome: Option<String>,
    pub conclusion_title: String,
    pub conclusion_summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SlashSkillRow {
    pub name: String,
    pub scope: String,
    pub description: String,
    pub disable_model_invocation: bool,
    pub user_invocable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetTaskRef {
    pub mode: String,
    pub task_id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPromptEntry {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalInboxItem {
    pub id: String,
    pub ticket_id: String,
    pub project_id: String,
    pub project_name: String,
    pub issued_by: String,
    pub origin_initiator: String,
    pub is_ceo_initiated: bool,
    pub kind_tag: String,
    pub title: String,
    pub reason: String,
    pub options: Vec<String>,
    pub reviewer_hint: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalAuditAdvice {
    pub status: String,
    pub verdict: String,
    pub advice: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalExtraMeta {
    pub multi_select: bool,
    pub workspace_cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointNodeEntry {
    pub ckpt_id: String,
    pub layer_label: String,
    pub summary: String,
    pub detail: String,
    pub abandoned_branch: bool,
    pub lesson_note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextLayerRow {
    pub order: u64,
    pub layer: String,
    pub role: String,
    pub bytes: u64,
    pub summary: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugRequestIndexRow {
    pub index: usize,
    pub request_id: String,
    pub phase: String,
    pub model: String,
    pub ts: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextMessageRow {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextRequestView {
    pub index: usize,
    pub request_id: String,
    pub phase: String,
    pub model: String,
    pub ts: String,
    pub layers: Vec<DebugContextLayerRow>,
    pub messages: Vec<DebugContextMessageRow>,
    pub tools: Vec<String>,
    pub response_text: String,
    pub response_tool_calls: Vec<String>,
    pub usage_line: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextLiveRoleStat {
    pub role: String,
    pub count: u64,
    pub chars: u64,
    pub estimated_tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextLiveMessageRow {
    pub index: usize,
    pub role: String,
    pub chars: u64,
    pub estimated_tokens: u64,
    pub truncated: bool,
    pub preview: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextLiveContext {
    pub message_count: usize,
    pub total_chars: u64,
    pub estimated_tokens: u64,
    pub by_role: Vec<DebugContextLiveRoleStat>,
    pub messages: Vec<DebugContextLiveMessageRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextBudget {
    pub used_tokens: u64,
    pub window_tokens: u64,
    pub system_prompt_tokens: u64,
    pub role_prompt_tokens: u64,
    pub tools_tokens: u64,
    pub checkpoints_total_tokens: u64,
    pub live_turn_tokens: u64,
    pub live_turn_estimated_tokens: u64,
    pub usage_source: String,
    pub is_estimated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugContextSnapshot {
    pub task_layers: Vec<DebugContextLayerRow>,
    pub request_index: Vec<DebugRequestIndexRow>,
    pub active_index: Option<usize>,
    pub selected_index: Option<usize>,
    pub active_request: Option<DebugContextRequestView>,
    pub total_requests: usize,
    pub live_context: Option<DebugContextLiveContext>,
    pub budget: Option<DebugContextBudget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugLedgerItem {
    pub id: String,
    pub severity: String,
    pub title: String,
    pub source_note: String,
    pub dispatched: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoDispatchStatusEntry {
    pub enabled: bool,
    pub in_progress_count: u32,
    pub configured_threshold: u32,
    pub cooldown_remaining_secs: u64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryReviewItem {
    pub id: String,
    pub scope_tag: String,
    pub title: String,
    pub reviewer_verdict: String,
    pub dot: DotSemantic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketLedgerRow {
    pub ticket_id: String,
    pub title: String,
    pub status: String,
    pub owner_agent_key: Option<String>,
    pub task_id: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeMetricRow {
    pub host_id: String,
    pub display_name: String,
    pub role_label: String,
    pub cpu_mem_label: String,
    pub status_label: String,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NodeRegistryRow {
    pub node_id: String,
    pub display_name: String,
    pub role: String,
    pub role_label: String,
    pub is_self: bool,
    pub online: bool,
    pub has_human_agent: bool,
    pub is_manual: bool,
    pub has_override: bool,
    pub archived: bool,
    pub node_type: String,
    pub platform: String,
    pub services: Vec<String>,
    pub agent_tier: String,
    pub note: String,
    pub has_storage: bool,
    pub storage_protocols: Vec<String>,
    pub storage_mount_hint: String,
    pub storage_priority: u32,
    pub is_global_default_storage: bool,
    pub probe_latency_ms: Option<u64>,
    pub probe_host: String,
    pub probe_port: Option<u16>,
    pub endpoint_url: String,
    pub cpu_mem_label: String,
    pub status_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoragePoolUiState {
    pub global_default_node_id: Option<String>,
    pub project_overrides: Vec<(String, String)>,
    pub resolved_default_node_id: Option<String>,
    pub resolved_default_name: Option<String>,
    pub resolved_scope: Option<String>,
    pub fail_closed_node_id: Option<String>,
    pub fail_closed_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatrolStatusRow {
    pub job_id: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub dot: DotSemantic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSessionRow {
    pub design_id: String,
    pub title: String,
    pub status: String,
    pub summary: String,
    pub doc_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderPoolOption {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub protocol: String,
    pub base_url: String,
    pub enabled: bool,
    pub max_tokens: u64,
    pub default_model: String,
    pub models: Vec<String>,
    pub has_api_key: bool,
    pub first_response_timeout_ms: u64,
    pub timeout_ms: Option<u64>,
    pub max_in_flight: Option<usize>,
    pub headers: BTreeMap<String, String>,
    pub send_prompt_cache_key: Option<bool>,
    pub prompt_cache_retention: String,
    pub anthropic_cache_ttl: String,
    pub oauth_authorized: bool,
    pub oauth_email: String,
    pub effort: String,
    pub healthy: bool,
    pub quota_note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectProviderOverrideState {
    pub default_provider: String,
    pub default_model: String,
    pub default_fallback_provider: String,
    pub default_fallback_model: String,
    pub default_failover_strategy: String,
    pub subagent_defaults: BTreeMap<String, RoleRoutingSlot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiV2ProviderScope {
    Project,
    ProjectTechMaster,
    Ceo,
    GlobalTechMaster,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiV2ProviderScopeRule {
    pub has_non_global_project: bool,
    pub is_ceo_session: bool,
    pub is_tech_master_active: bool,
    pub scope: UiV2ProviderScope,
}

// @table:decisions object=UiV2ProviderScope module=store
pub const UI_V2_PROVIDER_SCOPE_TABLE: &[UiV2ProviderScopeRule] = &[
    UiV2ProviderScopeRule {
        has_non_global_project: true,
        is_ceo_session: false,
        is_tech_master_active: false,
        scope: UiV2ProviderScope::Project,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: true,
        is_ceo_session: true,
        is_tech_master_active: false,
        scope: UiV2ProviderScope::Project,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: true,
        is_ceo_session: false,
        is_tech_master_active: true,
        scope: UiV2ProviderScope::ProjectTechMaster,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: true,
        is_ceo_session: true,
        is_tech_master_active: true,
        scope: UiV2ProviderScope::ProjectTechMaster,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: false,
        is_ceo_session: true,
        is_tech_master_active: false,
        scope: UiV2ProviderScope::Ceo,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: false,
        is_ceo_session: true,
        is_tech_master_active: true,
        scope: UiV2ProviderScope::GlobalTechMaster,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: false,
        is_ceo_session: false,
        is_tech_master_active: true,
        scope: UiV2ProviderScope::GlobalTechMaster,
    },
    UiV2ProviderScopeRule {
        has_non_global_project: false,
        is_ceo_session: false,
        is_tech_master_active: false,
        scope: UiV2ProviderScope::Global,
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoleRoutingSlot {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub failover_strategy: String,
    pub fallback_provider: String,
    pub fallback_model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageTimeBucket {
    pub label: String,
    pub total_tokens: u64,
    pub tokens_label: String,
    pub calls: u64,
    pub errors: u64,
    pub height_pct: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageStatsSummary {
    pub range_key: String,
    pub timezone: String,
    pub total_tokens_label: String,
    pub total_tokens_short: String,
    pub in_out_sub: String,
    pub calls_label: String,
    pub calls_short: String,
    pub avg_latency_sub: String,
    pub cache_hit_label: String,
    pub cache_hit_sub: String,
    pub errors_label: String,
    pub errors_short: String,
    pub time_series: Vec<UsageTimeBucket>,
    pub by_model_rows: Vec<Vec<String>>,
    pub by_project_rows: Vec<Vec<String>>,
    pub by_role_rows: Vec<Vec<String>>,
    pub by_task_rows: Vec<Vec<String>>,
    pub cache_anomaly_status: String,
    pub cache_anomaly_rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DynamicPluginItem {
    pub plugin_id: String,
    pub kind: String,
    pub risk_tier: String,
    pub status: String,
    pub active_version: String,
    pub lkg_version: String,
    pub staged_versions: Vec<String>,
    pub consecutive_failures: u32,
    pub sidecar_healthy: Option<bool>,
    pub in_flight: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginReceiptItem {
    pub receipt_id: String,
    pub plugin_id: String,
    pub version: String,
    pub rehearsal_task_id: String,
    pub passed: bool,
    pub crash_count: u32,
    pub error_count: u32,
    pub latency_p95_ms: u64,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpgradeInboxItemVm {
    pub request_id: String,
    pub dedup_key: String,
    pub target_plugin: String,
    pub category: String,
    pub summary: String,
    pub desired_capability: String,
    pub evidence_refs: Vec<String>,
    pub reporters: Vec<String>,
    pub report_count: u32,
    pub triage_summary: Option<String>,
    pub status: String,
    pub auto_promote_low_risk: bool,
    pub worktree_hint: Option<String>,
    pub rehearsal_receipt_id: Option<String>,
    pub reject_reason: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub approved_at_ms: Option<u64>,
    pub decided_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CordisServiceSpecVm {
    pub name: String,
    pub contract_version: String,
    pub provider_fiber_id: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CordisFiberVm {
    pub fiber_id: String,
    pub plugin_id: String,
    pub version: String,
    pub scope: String,
    pub status: String,
    pub provides: Vec<String>,
    pub injects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CordisGraphVm {
    pub fibers: Vec<CordisFiberVm>,
    pub services: Vec<CordisServiceSpecVm>,
    pub scopes: Vec<String>,
    pub lkg_retention: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BedrockHealthVm {
    pub kv_cache_prefix_hit_rate_pct: f64,
    pub compaction_trigger_count: u64,
    pub turn_stall_or_timeout_count: u64,
    pub boot_recovery_quarantine_count: u64,
    pub lease_epoch_conflict_count: u64,
    pub observing_plugins_count: usize,
    pub sealed_bedrock_version: Option<String>,
    pub healthy: bool,
    pub anomalies: Vec<String>,
    pub captured_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultEntryRow {
    pub device_key: String,
    pub label: String,
    pub badges: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonPermissionRow {
    pub id: String,
    pub name: String,
    pub status: String,
    pub required: bool,
    pub needs_restart: bool,
    pub can_activate: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidStoragePolicyState {
    pub loaded: bool,
    pub permission_granted: bool,
    pub download_readable: bool,
    pub root_enabled: bool,
    pub read_only_by_default: bool,
    pub writable_allowlist: Vec<String>,
    pub raw_mounted_folders_json: String,
}

impl Default for AndroidStoragePolicyState {
    fn default() -> Self {
        Self {
            loaded: false,
            permission_granted: false,
            download_readable: false,
            root_enabled: false,
            read_only_by_default: true,
            writable_allowlist: Vec::new(),
            raw_mounted_folders_json: "[]".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZTermAuthMode {
    #[default]
    LoggedOut,
    Daemon,
    StandaloneRelay,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ZTermMachineEntry {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub shell_kind: String,
    pub online: bool,
    pub is_local: bool,
    pub endpoint_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ZTermExecResultState {
    pub ok: bool,
    pub device: String,
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub route_used: String,
    pub duration_ms: Option<u64>,
    pub timed_out: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ZTermRemoteState {
    pub loaded: bool,
    pub auth_mode: ZTermAuthMode,
    pub daemon_available: bool,
    pub logged_in: bool,
    pub username: String,
    pub relay_base_url: String,
    pub local_device_id: String,
    pub selected_device_id: String,
    pub selected_device_name: String,
    pub last_command: String,
    pub exec_in_flight: bool,
    pub auth_error: String,
    pub machines: Vec<ZTermMachineEntry>,
    pub last_exec: Option<ZTermExecResultState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PRootSandboxBindMountState {
    pub host_path: String,
    pub guest_path: String,
    pub read_only: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PRootSandboxExecResultState {
    pub ok: bool,
    pub shell_mode: String,
    pub fallback: bool,
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    pub blocked_reason: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PRootSandboxState {
    pub loaded: bool,
    pub installed: bool,
    pub enabled: bool,
    pub alpine_version: String,
    pub shell_mode: String,
    pub wrapper_path: String,
    pub rootfs_path: String,
    pub proot_available: bool,
    pub execution_mode: String,
    pub ro_enforcement: String,
    pub mirror_id: String,
    pub last_error: String,
    pub bind_mounts: Vec<PRootSandboxBindMountState>,
    pub last_command: String,
    pub exec_in_flight: bool,
    pub last_exec: Option<PRootSandboxExecResultState>,
}

impl Default for PRootSandboxState {
    fn default() -> Self {
        Self {
            loaded: false,
            installed: false,
            enabled: false,
            alpine_version: String::new(),
            shell_mode: "system_sh".to_string(),
            wrapper_path: String::new(),
            rootfs_path: String::new(),
            proot_available: false,
            execution_mode: "unavailable".to_string(),
            ro_enforcement: "pdp_policy_wrapper".to_string(),
            mirror_id: String::new(),
            last_error: String::new(),
            bind_mounts: Vec::new(),
            last_command: String::new(),
            exec_in_flight: false,
            last_exec: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MobileDeviceSecurityMode {
    #[default]
    DailyDriver,
    SpareUnattended,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VScreenDisplayEntry {
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub name: String,
    pub package_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VScreenStatusState {
    pub loaded: bool,
    pub security_mode: MobileDeviceSecurityMode,
    pub allow_remote_control: bool,
    pub preferred_channel: String,
    pub extra_blocked_packages: Vec<String>,
    pub channel: String,
    pub active_displays: Vec<VScreenDisplayEntry>,
    pub active_display_id: Option<u32>,
    pub display0_package: String,
    pub conflict_paused: bool,
    pub blocked_reason: String,
    pub requires_human: bool,
    pub last_screenshot_jpeg_base64: Option<String>,
    pub last_ui_tree: String,
    pub last_package_name: String,
    pub target_device: String,
    pub in_flight: bool,
    pub takeover_active: bool,
    pub last_error: String,
}

impl Default for VScreenStatusState {
    fn default() -> Self {
        Self {
            loaded: false,
            security_mode: MobileDeviceSecurityMode::DailyDriver,
            allow_remote_control: false,
            preferred_channel: "auto".to_string(),
            extra_blocked_packages: Vec::new(),
            channel: "inactive".to_string(),
            active_displays: Vec::new(),
            active_display_id: None,
            display0_package: String::new(),
            conflict_paused: false,
            blocked_reason: String::new(),
            requires_human: false,
            last_screenshot_jpeg_base64: None,
            last_ui_tree: String::new(),
            last_package_name: String::new(),
            target_device: String::new(),
            in_flight: false,
            takeover_active: false,
            last_error: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionSearchHit {
    pub session_id: String,
    pub agent_key: String,
    pub project_id: String,
    pub title: String,
    pub archived: bool,
    pub has_live_task: bool,
    pub updated_at: String,
    pub preview: String,
    pub snippet: String,
    pub matched_in_body: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AndroidBrowserSearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileExecUiState {
    pub active_tab: String,
    pub a11y_connected: bool,
    pub a11y_shizuku_ready: bool,
    pub a11y_foreground_pkg: String,
    pub a11y_last_action_msg: String,
    pub a11y_screenshot_b64: Option<String>,
    pub launch_pkg_input: String,
    pub browser_query_input: String,
    pub browser_results: Vec<AndroidBrowserSearchResult>,
    pub browser_screenshot_b64: Option<String>,
    pub browser_tab_count: usize,
    pub browser_last_msg: String,
}

impl Default for MobileExecUiState {
    fn default() -> Self {
        Self {
            active_tab: "screen".to_string(),
            a11y_connected: false,
            a11y_shizuku_ready: false,
            a11y_foreground_pkg: String::new(),
            a11y_last_action_msg: String::new(),
            a11y_screenshot_b64: None,
            launch_pkg_input: String::new(),
            browser_query_input: String::new(),
            browser_results: Vec::new(),
            browser_screenshot_b64: None,
            browser_tab_count: 0,
            browser_last_msg: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLiveState {
    pub device: String,
    pub session_id: String,
    pub control_mode: String,
    pub url: String,
    pub frame_data_url: Option<String>,
    pub width: u32,
    pub height: u32,
    pub lease_revision: u64,
    pub nodes: Vec<String>,
}

impl Default for BrowserLiveState {
    fn default() -> Self {
        Self {
            device: "local".to_string(),
            session_id: String::new(),
            control_mode: "agent_active".to_string(),
            url: String::new(),
            frame_data_url: None,
            width: 1280,
            height: 800,
            lease_revision: 0,
            nodes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveIntakeEntry {
    pub request_id: String,
    pub agent_key: String,
    pub session_id: String,
    pub project_id: Option<String>,
    pub stage: String,
    pub attempt: u32,
    pub task_id: Option<String>,
    pub preview_text: String,
    pub started_at: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubmissionEntry {
    pub agent_key: String,
    pub session_id: String,
    pub text: String,
    pub started_at_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskLiveTelemetry {
    pub semantic_stage: String,
    pub wait_detail: String,
    pub wait_fire_at: String,
    pub progress_note: String,
    pub started_at: String,
    pub last_activity_at: String,
    pub model: String,
    pub provider_id: String,
    pub step_count: u64,
    pub model_calls: u64,
    pub tool_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
    pub last_request_input_tokens: u64,
    pub last_request_output_tokens: u64,
    pub last_request_cached_input_tokens: u64,
    pub last_request_latency_ms: u64,
    pub total_latency_ms: u64,
    pub context_window_tokens: u64,
}

impl TaskLiveTelemetry {
    pub fn token_speed_tps(&self) -> Option<f64> {
        if self.last_request_output_tokens > 0 && self.last_request_latency_ms > 0 {
            Some((self.last_request_output_tokens as f64) * 1000.0 / (self.last_request_latency_ms as f64))
        } else if self.output_tokens > 0 && self.total_latency_ms > 0 {
            Some((self.output_tokens as f64) * 1000.0 / (self.total_latency_ms as f64))
        } else {
            None
        }
    }
}

pub fn format_token_speed_label(tps: f64) -> String {
    if !tps.is_finite() || tps <= 0.0 {
        String::new()
    } else if tps >= 100.0 {
        format!("{tps:.0} tok/s")
    } else {
        format!("{tps:.1} tok/s")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveAskUser {
    pub question: String,
    pub options: Vec<String>,
    pub mode: String,
    pub answer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveJournalStep {
    pub id: String,
    pub kind: String,
    pub icon_kind: String,
    pub title: String,
    pub detail: String,
    pub status: String,
    pub ts: String,
    pub ask: Option<LiveAskUser>,
    pub token_speed_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskDetailView {
    pub task_id: String,
    pub title: String,
    pub directive: String,
    pub status_label: String,
    pub agent_key: Option<String>,
    pub project_id: Option<String>,
    pub workspace_cwd: Option<String>,
    pub output_markdown: String,
    pub error_text: Option<String>,
    pub recovery_class: Option<String>,
    pub waiting_question: Option<String>,
    pub archived: bool,
    pub pending_approval: bool,
    pub changed_files: Vec<String>,
    pub plan_steps: Vec<(String, String)>,
    pub journal_traces: Vec<ToolTraceItem>,
    pub journal_events: Vec<(String, String)>,
    pub live_steps: Vec<LiveJournalStep>,
    pub latest_headline: String,
    pub live_prose: String,
    pub live_thinking: String,
    pub started_at: String,
    pub last_activity_at: String,
    pub semantic_stage: String,
    pub loading: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteServerFlags {
    pub global_paused: bool,
    pub restarting_freeze: bool,
    pub qq_gateway_on: bool,
    pub sandbox_fence_on: bool,
    pub low_power_mode: bool,
    pub active_daemon_version: String,
    pub ota_staged_version: Option<String>,
    pub ota_staged_release_id: Option<String>,
    pub lkg_backup_version: String,
    pub status_notice: Option<String>,
    /// Error-severity notice rendered with an abnormal dot, kept apart from informational notices.
    pub status_error_notice: Option<String>,
}

impl Default for RemoteServerFlags {
    fn default() -> Self {
        Self {
            global_paused: false,
            restarting_freeze: false,
            qq_gateway_on: true,
            sandbox_fence_on: true,
            low_power_mode: false,
            active_daemon_version: "v0.2.0-rust".to_string(),
            ota_staged_version: Some("v0.2.1-wasm-ready".to_string()),
            ota_staged_release_id: None,
            lkg_backup_version: "v0.1.9-lkg".to_string(),
            status_notice: None,
            status_error_notice: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsDirEntry {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspaceDirBrowserState {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub basename: String,
    pub exists: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub filter_query: String,
    pub dirs: Vec<FsDirEntry>,
}

/// Declarative action protocol dispatched by DOM events, native bridge callbacks, or WASM tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiV2Action {
    Boot {
        viewport_width_px: u32,
    },
    Resize {
        viewport_width_px: u32,
    },
    Route {
        action_key: String,
    },
    SelectProject {
        project_id: String,
    },
    SelectSession {
        agent_key: String,
    },
    SelectChatSession {
        agent_key: String,
        session_id: String,
    },
    CreateChatSession {
        agent_key: String,
        kind: String,
    },
    ConfirmNewMainSession {
        agent_key: String,
    },
    CancelNewSessionDialog,
    ArchiveChatSession {
        agent_key: String,
        session_id: String,
    },
    DeleteChatSession {
        agent_key: String,
        session_id: String,
    },
    RestoreChatSession {
        agent_key: String,
        session_id: String,
    },
    ReviveChatSession {
        agent_key: String,
        session_id: String,
        confirm_transfer: bool,
    },
    ConfirmIngressTransfer,
    CancelIngressTransfer,
    SetSessionFilter {
        query: String,
    },
    OpenPanel {
        panel_tab: String,
    },
    SetStatsRange {
        range: String,
    },
    SetStatsScope {
        scope: String,
    },
    SetStatsBreakdownTab {
        tab: String,
    },
    RefreshStats,
    SetSessionSubview {
        subview: String,
    },
    BoardUiControl {
        op: String,
        value: String,
    },
    FocusWorker {
        task_id: String,
    },
    ToggleFreshness,
    SetDebugMode {
        on: bool,
    },
    SetBoardSubview {
        subview: String,
    },
    SelectDebugRequest {
        index: usize,
    },
    SelectContextLayer {
        order: Option<u64>,
    },
    SelectContextLiveMessage {
        index: Option<usize>,
    },
    RaiseSystemDanger {
        message: String,
    },
    DismissDanger,
    OpenThinkingModal {
        task_id: String,
    },
    CloseThinkingModal,
    DrillTask {
        task_id: String,
    },
    ExitDrill,
    OpenPreview {
        kind: DrawerKind,
        target: String,
    },
    CloseOverlays,
    ToggleDrawerFullscreen,
    ToggleFold {
        fold_key: String,
    },
    ToggleTriageItem {
        domain: String,
        item_id: String,
    },
    SelectTop5Bugs,
    SubmitTriage {
        domain: String,
        approve: bool,
        force: bool,
    },
    SetSettingsLayer {
        layer: SettingsLayer,
    },
    SetServerSettingsTab {
        tab: String,
    },
    PickEndpoint {
        raw_endpoint: String,
    },
    SelectHost {
        host_id: String,
    },
    ToggleTokenVisibility,
    SaveAndProbeEndpoint {
        raw_url: String,
        bearer_token: String,
    },
    SwitchAccount,
    CycleProvider,
    CycleModel,
    ToggleProjectOverride,
    ToggleTurbo,
    ComposerInput {
        text: String,
    },
    ExecuteSlash {
        command: String,
    },
    SetTargetTaskRef {
        mode: String,
        task_id: String,
        title: String,
    },
    ClearTargetTaskRef,
    AttachImage {
        media_type: String,
        data_base64: String,
    },
    ClearImages,
    SetTechMasterMode {
        enabled: bool,
    },
    ApplyBootUrlRoute {
        project_id: String,
        agent_key: String,
        session_id: String,
        panel_tab: String,
        drill_task_id: String,
    },
    SubmitPrompt {
        text: String,
        mode: Option<String>,
        agent_mode: Option<String>,
    },
    LoadOlderChat,
    MergeSteerQueue,
    RerunTurn {
        turn_id: String,
    },
    MessageInteract {
        event: String,
        turn_id: String,
        text: String,
    },
    ResolveAskUser {
        turn_id: String,
        chosen_option: String,
    },
    TaskOp {
        task_id: String,
        op: String,
    },
    CreateWorkspace {
        name: String,
        cwd: String,
    },
    BrowseWorkspaceDir {
        path: String,
    },
    FilterWorkspaceDirs {
        query: String,
    },
    UpdateWorkspace {
        ws_id: String,
        name: String,
        cwd: String,
    },
    UpdateProject {
        project_id: String,
        name: String,
        cwd: String,
        max_concurrency: Option<u32>,
    },
    AddAllowedPath {
        path: String,
    },
    BackendOp {
        resource: String,
        target_id: String,
        op: String,
        arg1: String,
        arg2: String,
        arg3: String,
    },
    RefreshLiveState,
    ToggleGlobalPause,
    ToggleRemoteFlag {
        flag: String,
    },
    ToggleVoice,
    UserScroll {
        scroll_top: i32,
        client_height: i32,
        scroll_height: i32,
    },
    JumpToBottom,
    IngestHttpResponse {
        tag: String,
        status_code: u16,
        content_type: String,
        body: String,
    },
    IngestSseEvent {
        event_name: String,
        seq: Option<u64>,
        data_json: String,
    },
    NoteLiveConnection {
        ok: bool,
    },
    OpenGlobalSearch {
        scope: Option<String>,
        project_id: Option<String>,
    },
    CloseGlobalSearch,
    SetGlobalSearchQuery {
        query: String,
    },
    SetGlobalSearchScope {
        scope: String,
    },
    SetGlobalSearchKind {
        kind: String,
    },
    ToggleGlobalSearchBody,
    ToggleProjectHistoryExpand {
        project_id: String,
    },
    SelectSearchHit {
        agent_key: String,
        session_id: String,
        project_id: Option<String>,
    },
    ToggleScopeMenu,
    ToggleComposerPlus,
    ToggleComposerEffort,
    ToggleComposerMode,
    CloseTransientPopovers,
    RetryChatHistory,
    SetMobileExecTab {
        tab: String,
    },
}

fn act_str_field(v: &serde_json::Value, k: &str) -> String {
    v.get(k)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn act_u32_field(v: &serde_json::Value, k: &str, def: u32) -> u32 {
    v.get(k)
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(def)
}

fn act_i32_field(v: &serde_json::Value, k: &str) -> i32 {
    v.get(k)
        .and_then(serde_json::Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn act_bool_field(v: &serde_json::Value, k: &str, def: bool) -> bool {
    v.get(k).and_then(serde_json::Value::as_bool).unwrap_or(def)
}

fn act_opt_trimmed_str(v: &serde_json::Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn act_lenient_u64(v: &serde_json::Value, k: &str) -> Option<u64> {
    v.get(k)
        .and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
}

// @table:protocols id=ha_ui.ui_v2_action_wire_decoder object=UiV2Action module=store direction=inbound protocol=ui-v2-action-wire
const UI_V2_ACTION_WIRE_DECODER_TABLE: &[(&str, fn(&serde_json::Value) -> UiV2Action)] = &[
    ("boot", |v| UiV2Action::Boot {
        viewport_width_px: act_u32_field(v, "viewport_width_px", 392),
    }),
    ("resize", |v| UiV2Action::Resize {
        viewport_width_px: act_u32_field(v, "viewport_width_px", 392),
    }),
    ("route", |v| UiV2Action::Route {
        action_key: act_str_field(v, "action_key"),
    }),
    ("select_project", |v| UiV2Action::SelectProject {
        project_id: act_str_field(v, "project_id"),
    }),
    ("select_session", |v| UiV2Action::SelectSession {
        agent_key: act_str_field(v, "agent_key"),
    }),
    ("select_chat_session", |v| UiV2Action::SelectChatSession {
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
    }),
    ("create_chat_session", |v| UiV2Action::CreateChatSession {
        agent_key: act_str_field(v, "agent_key"),
        kind: act_str_field(v, "kind"),
    }),
    ("confirm_new_main_session", |v| UiV2Action::ConfirmNewMainSession {
        agent_key: act_str_field(v, "agent_key"),
    }),
    ("cancel_new_session_dialog", |_| UiV2Action::CancelNewSessionDialog),
    ("close_new_session_dialog", |_| UiV2Action::CancelNewSessionDialog),
    ("archive_chat_session", |v| UiV2Action::ArchiveChatSession {
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
    }),
    ("delete_chat_session", |v| UiV2Action::DeleteChatSession {
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
    }),
    ("restore_chat_session", |v| UiV2Action::RestoreChatSession {
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
    }),
    ("revive_chat_session", |v| UiV2Action::ReviveChatSession {
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
        confirm_transfer: act_bool_field(v, "confirm_transfer", false),
    }),
    ("confirm_ingress_transfer", |_| UiV2Action::ConfirmIngressTransfer),
    ("cancel_ingress_transfer", |_| UiV2Action::CancelIngressTransfer),
    ("set_session_filter", |v| UiV2Action::SetSessionFilter {
        query: act_str_field(v, "query"),
    }),
    ("open_panel", |v| UiV2Action::OpenPanel {
        panel_tab: act_str_field(v, "panel_tab"),
    }),
    ("set_session_subview", |v| UiV2Action::SetSessionSubview {
        subview: act_str_field(v, "subview"),
    }),
    ("board_ui_control", |v| UiV2Action::BoardUiControl {
        op: act_str_field(v, "op"),
        value: act_str_field(v, "value"),
    }),
    ("set_stats_range", |v| UiV2Action::SetStatsRange {
        range: act_str_field(v, "range"),
    }),
    ("set_stats_scope", |v| UiV2Action::SetStatsScope {
        scope: act_str_field(v, "scope"),
    }),
    ("set_stats_breakdown_tab", |v| UiV2Action::SetStatsBreakdownTab {
        tab: act_str_field(v, "tab"),
    }),
    ("refresh_stats", |_| UiV2Action::RefreshStats),
    ("focus_worker", |v| UiV2Action::FocusWorker {
        task_id: act_str_field(v, "task_id"),
    }),
    ("toggle_freshness", |_| UiV2Action::ToggleFreshness),
    ("set_debug_mode", |v| UiV2Action::SetDebugMode {
        on: act_bool_field(v, "on", false),
    }),
    ("set_board_subview", |v| UiV2Action::SetBoardSubview {
        subview: act_str_field(v, "subview"),
    }),
    ("select_debug_request", |v| UiV2Action::SelectDebugRequest {
        index: act_lenient_u64(v, "req_index").unwrap_or(0) as usize,
    }),
    ("select_context_layer", |v| UiV2Action::SelectContextLayer {
        order: act_lenient_u64(v, "layer_order").filter(|n| *n > 0),
    }),
    ("select_context_live_msg", |v| UiV2Action::SelectContextLiveMessage {
        index: act_lenient_u64(v, "live_index").map(|n| n as usize),
    }),
    ("raise_system_danger", |v| UiV2Action::RaiseSystemDanger {
        message: act_str_field(v, "message"),
    }),
    ("dismiss_danger", |_| UiV2Action::DismissDanger),
    ("open_thinking_modal", |v| UiV2Action::OpenThinkingModal {
        task_id: act_str_field(v, "task_id"),
    }),
    ("close_thinking_modal", |_| UiV2Action::CloseThinkingModal),
    ("drill_task", |v| UiV2Action::DrillTask {
        task_id: act_str_field(v, "task_id"),
    }),
    ("exit_drill", |_| UiV2Action::ExitDrill),
    ("open_preview", |v| UiV2Action::OpenPreview {
        kind: crate::wire_tables::parse_preview_drawer_kind_wire(&act_str_field(v, "kind")),
        target: act_str_field(v, "target"),
    }),
    ("close_overlays", |_| UiV2Action::CloseOverlays),
    ("toggle_drawer_fullscreen", |_| UiV2Action::ToggleDrawerFullscreen),
    ("toggle_fold", |v| UiV2Action::ToggleFold {
        fold_key: act_str_field(v, "fold_key"),
    }),
    ("toggle_triage_item", |v| UiV2Action::ToggleTriageItem {
        domain: act_str_field(v, "domain"),
        item_id: act_str_field(v, "item_id"),
    }),
    ("select_top5_bugs", |_| UiV2Action::SelectTop5Bugs),
    ("submit_triage", |v| UiV2Action::SubmitTriage {
        domain: act_str_field(v, "domain"),
        approve: act_bool_field(v, "approve", true),
        force: act_bool_field(v, "force", false),
    }),
    ("set_settings_layer", |v| {
        let layer = if act_str_field(v, "layer") == "remote_server_and_providers" {
            SettingsLayer::RemoteServerAndProviders
        } else {
            SettingsLayer::ClientConnectionAndAccount
        };
        UiV2Action::SetSettingsLayer { layer }
    }),
    ("set_server_settings_tab", |v| UiV2Action::SetServerSettingsTab {
        tab: act_str_field(v, "tab"),
    }),
    ("pick_endpoint", |v| UiV2Action::PickEndpoint {
        raw_endpoint: act_str_field(v, "raw_endpoint"),
    }),
    ("select_host", |v| UiV2Action::SelectHost {
        host_id: act_str_field(v, "host_id"),
    }),
    ("toggle_token_visibility", |_| UiV2Action::ToggleTokenVisibility),
    ("save_and_probe_endpoint", |v| UiV2Action::SaveAndProbeEndpoint {
        raw_url: act_str_field(v, "raw_url"),
        bearer_token: act_str_field(v, "bearer_token"),
    }),
    ("switch_account", |_| UiV2Action::SwitchAccount),
    ("cycle_provider", |_| UiV2Action::CycleProvider),
    ("cycle_model", |_| UiV2Action::CycleModel),
    ("toggle_project_override", |_| UiV2Action::ToggleProjectOverride),
    ("toggle_turbo", |_| UiV2Action::ToggleTurbo),
    ("composer_input", |v| UiV2Action::ComposerInput {
        text: act_str_field(v, "text"),
    }),
    ("execute_slash", |v| UiV2Action::ExecuteSlash {
        command: act_str_field(v, "command"),
    }),
    ("set_target_task_ref", |v| UiV2Action::SetTargetTaskRef {
        mode: act_str_field(v, "mode"),
        task_id: act_str_field(v, "task_id"),
        title: act_str_field(v, "title"),
    }),
    ("clear_target_task_ref", |_| UiV2Action::ClearTargetTaskRef),
    ("attach_image", |v| UiV2Action::AttachImage {
        media_type: act_str_field(v, "media_type"),
        data_base64: act_str_field(v, "data_base64"),
    }),
    ("clear_images", |_| UiV2Action::ClearImages),
    ("set_tech_master_mode", |v| UiV2Action::SetTechMasterMode {
        enabled: act_bool_field(v, "enabled", false),
    }),
    ("apply_boot_url_route", |v| UiV2Action::ApplyBootUrlRoute {
        project_id: act_str_field(v, "project_id"),
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
        panel_tab: act_str_field(v, "panel_tab"),
        drill_task_id: act_str_field(v, "drill_task_id"),
    }),
    ("submit_prompt", |v| UiV2Action::SubmitPrompt {
        text: act_str_field(v, "text"),
        mode: act_opt_trimmed_str(v, "mode"),
        agent_mode: act_opt_trimmed_str(v, "agent_mode"),
    }),
    ("load_older_chat", |_| UiV2Action::LoadOlderChat),
    ("merge_steer_queue", |_| UiV2Action::MergeSteerQueue),
    ("rerun_turn", |v| UiV2Action::RerunTurn {
        turn_id: act_str_field(v, "turn_id"),
    }),
    ("message_interact", |v| UiV2Action::MessageInteract {
        event: act_str_field(v, "event"),
        turn_id: act_str_field(v, "turn_id"),
        text: act_str_field(v, "text"),
    }),
    ("resolve_ask_user", |v| UiV2Action::ResolveAskUser {
        turn_id: act_str_field(v, "turn_id"),
        chosen_option: act_str_field(v, "chosen_option"),
    }),
    ("task_op", |v| UiV2Action::TaskOp {
        task_id: act_str_field(v, "task_id"),
        op: act_str_field(v, "op"),
    }),
    ("create_workspace", |v| UiV2Action::CreateWorkspace {
        name: act_str_field(v, "name"),
        cwd: act_str_field(v, "cwd"),
    }),
    ("browse_workspace_dir", |v| UiV2Action::BrowseWorkspaceDir {
        path: act_str_field(v, "path"),
    }),
    ("filter_workspace_dirs", |v| UiV2Action::FilterWorkspaceDirs {
        query: act_str_field(v, "query"),
    }),
    ("update_workspace", |v| UiV2Action::UpdateWorkspace {
        ws_id: act_str_field(v, "ws_id"),
        name: act_str_field(v, "name"),
        cwd: act_str_field(v, "cwd"),
    }),
    ("update_project", |v| UiV2Action::UpdateProject {
        project_id: act_str_field(v, "project_id"),
        name: act_str_field(v, "name"),
        cwd: act_str_field(v, "cwd"),
        max_concurrency: v
            .get("max_concurrency")
            .or_else(|| v.get("maxConcurrency"))
            .and_then(|x| {
                x.as_u64()
                    .or_else(|| x.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
            .and_then(|n| u32::try_from(n).ok())
            .map(|n| n.clamp(1, 32)),
    }),
    ("add_allowed_path", |v| UiV2Action::AddAllowedPath {
        path: act_str_field(v, "path"),
    }),
    ("backend_op", |v| UiV2Action::BackendOp {
        resource: act_str_field(v, "resource"),
        target_id: act_str_field(v, "target_id"),
        op: act_str_field(v, "op"),
        arg1: act_str_field(v, "arg1"),
        arg2: act_str_field(v, "arg2"),
        arg3: act_str_field(v, "arg3"),
    }),
    ("refresh_live_state", |_| UiV2Action::RefreshLiveState),
    ("toggle_global_pause", |_| UiV2Action::ToggleGlobalPause),
    ("toggle_remote_flag", |v| UiV2Action::ToggleRemoteFlag {
        flag: act_str_field(v, "flag"),
    }),
    ("toggle_voice", |_| UiV2Action::ToggleVoice),
    ("user_scroll", |v| UiV2Action::UserScroll {
        scroll_top: act_i32_field(v, "scroll_top"),
        client_height: act_i32_field(v, "client_height"),
        scroll_height: act_i32_field(v, "scroll_height"),
    }),
    ("jump_to_bottom", |_| UiV2Action::JumpToBottom),
    ("ingest_http_response", |v| {
        let status_raw = v
            .get("status_code")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let status_code = u16::try_from(status_raw).unwrap_or(500);
        UiV2Action::IngestHttpResponse {
            tag: act_str_field(v, "tag"),
            status_code,
            content_type: act_str_field(v, "content_type"),
            body: act_str_field(v, "body"),
        }
    }),
    ("ingest_sse_event", |v| UiV2Action::IngestSseEvent {
        event_name: act_str_field(v, "event_name"),
        seq: v.get("seq").and_then(serde_json::Value::as_u64),
        data_json: act_str_field(v, "data_json"),
    }),
    ("note_live_connection", |v| UiV2Action::NoteLiveConnection {
        ok: act_bool_field(v, "ok", true),
    }),
    ("open_global_search", |v| UiV2Action::OpenGlobalSearch {
        scope: act_opt_trimmed_str(v, "scope"),
        project_id: v
            .get("project_id")
            .or_else(|| v.get("projectId"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    }),
    ("close_global_search", |_| UiV2Action::CloseGlobalSearch),
    ("set_global_search_query", |v| UiV2Action::SetGlobalSearchQuery {
        query: act_str_field(v, "query"),
    }),
    ("set_global_search_scope", |v| UiV2Action::SetGlobalSearchScope {
        scope: act_str_field(v, "scope"),
    }),
    ("set_global_search_kind", |v| UiV2Action::SetGlobalSearchKind {
        kind: act_str_field(v, "kind"),
    }),
    ("toggle_global_search_body", |_| UiV2Action::ToggleGlobalSearchBody),
    ("toggle_project_history_expand", |v| UiV2Action::ToggleProjectHistoryExpand {
        project_id: act_str_field(v, "project_id"),
    }),
    ("select_search_hit", |v| UiV2Action::SelectSearchHit {
        agent_key: act_str_field(v, "agent_key"),
        session_id: act_str_field(v, "session_id"),
        project_id: act_opt_trimmed_str(v, "project_id"),
    }),
    ("toggle_scope_menu", |_| UiV2Action::ToggleScopeMenu),
    ("toggle_composer_plus", |_| UiV2Action::ToggleComposerPlus),
    ("toggle_composer_effort", |_| UiV2Action::ToggleComposerEffort),
    ("toggle_composer_mode", |_| UiV2Action::ToggleComposerMode),
    ("close_transient_popovers", |_| UiV2Action::CloseTransientPopovers),
    ("retry_chat_history", |_| UiV2Action::RetryChatHistory),
    ("set_mobile_exec_tab", |v| UiV2Action::SetMobileExecTab {
        tab: act_str_field(v, "tab"),
    }),
];

impl UiV2Action {
    /// Decodes a `UiV2Action` from wire JSON without pulling in internally-tagged serde `Content` visitors.
    pub fn from_json_value(v: &serde_json::Value) -> Result<Self, String> {
        let act = v
            .get("act")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "missing `act` string".to_string())?;
        appsdk_table_engine::find_rule(UI_V2_ACTION_WIRE_DECODER_TABLE, |r| r.0 == act)
            .expect("UI_V2_ACTION_WIRE_DECODER_TABLE unique")
            .map(|(_, decode)| decode(v))
            .ok_or_else(|| format!("未知 UI V2 动作 `{act}`"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwarmBoardNoteEntry {
    pub seq: u64,
    pub ts: String,
    pub from_task_id: Option<String>,
    pub from_name: String,
    pub from_role: String,
    pub kind: String,
    pub text: String,
}

pub struct UiV2AppStore {
    pub scene: PrimaryScene,
    pub drawer: DrawerSheetState,
    pub active_center_tab: String,
    pub ceo_agent_key: String,
    pub active_project_id: String,
    pub active_agent_key: String,
    pub active_session_id: String,
    pub sessions_by_agent: BTreeMap<String, Vec<ChatSessionSummary>>,
    pub active_session_by_agent: BTreeMap<String, String>,
    pub session_filter_query: String,
    pub pending_ingress_transfer: Option<PendingIngressTransfer>,
    pub global_search_open: bool,
    pub global_search_query: String,
    pub global_search_scope: String,
    pub global_search_project_id: Option<String>,
    pub global_search_kind: String,
    pub global_search_include_body: bool,
    pub global_search_hits: Vec<SessionSearchHit>,
    pub global_search_loading: bool,
    pub expanded_history_projects: BTreeSet<String>,
    pub search_highlight_session_id: Option<String>,
    pub boot_now_ms: i64,
    pub session_seen_at_ms: BTreeMap<String, i64>,
    pub session_completed_at_ms: BTreeMap<String, i64>,
    pub live_session_slots: BTreeSet<String>,
    pub session_seen_dirty: bool,
    pub scope_menu_open: bool,
    pub composer_plus_open: bool,
    pub composer_effort_open: bool,
    pub composer_mode_open: bool,
    pub new_session_dialog_open: bool,
    pub active_drill_task_id: Option<String>,
    pub session_subview: String,
    pub active_worker_focus: String,
    pub freshness_open: bool,
    pub debug_mode: bool,
    pub system_danger_message: Option<String>,
    pub preview_target: String,
    pub markdown_preview_title: String,
    pub markdown_preview_content: String,
    pub thinking_modal_task_id: Option<String>,
    pub startup_gate_reason: Option<String>,
    pub sse_store: SseDeltaStore,
    pub conn: ClientConnectionState,
    pub auth_issue: Option<RemoteAuthIssueKind>,
    pub folds: FoldSet,
    pub approval_selection: BatchSelection,
    pub bug_selection: BatchSelection,
    pub memory_selection: BatchSelection,
    pub swarm_board_project_id: Option<String>,
    pub swarm_board_root_task_id: Option<String>,
    pub swarm_board_notes: Vec<SwarmBoardNoteEntry>,
    pub swarm_board_latest_by_task: BTreeMap<String, SwarmBoardNoteEntry>,
    pub board_selected_root_task_id: Option<String>,
    pub board_selected_node_id: Option<String>,
    pub board_project_filter: String,
    pub board_comm_filter: String,
    pub board_subview: String,
    pub scroll_anchor: ScrollAnchorState,
    pub hosts: Vec<DiscoveredHostNode>,
    pub node_metrics: Vec<NodeMetricRow>,
    pub node_registry: Vec<NodeRegistryRow>,
    pub active_ceo_node_id: Option<String>,
    pub has_active_ceo: bool,
    pub can_mutate_global_registry: bool,
    pub storage_pool: StoragePoolUiState,
    pub nodes_subview: String,
    pub nodes_filter_type: String,
    pub nodes_filter_platform: String,
    pub nodes_filter_tier: String,
    pub selected_node_id: Option<String>,
    pub manual_node_form_open: bool,
    pub node_action_notice: Option<String>,
    pub global_agents: Vec<AgentSessionEntry>,
    pub workspaces: Vec<WorkspaceEntryRow>,
    pub ws_dir_browser: WorkspaceDirBrowserState,
    pub projects: Vec<WorkspaceProjectEntry>,
    pub provider_pool: Vec<ProviderPoolOption>,
    pub default_provider_id: String,
    pub default_model_id: String,
    pub default_fallback_provider: String,
    pub default_fallback_model: String,
    pub role_routing: BTreeMap<String, RoleRoutingSlot>,
    pub project_provider_overrides: BTreeMap<String, ProjectProviderOverrideState>,
    pub provider_model: ProviderModelViewState,
    pub provider_ui_tab: String,
    pub provider_ui_scope: String,
    pub provider_ui_show_more_roles: bool,
    pub provider_ui_open_cell: Option<(String, String)>,
    pub provider_ui_picker_provider: String,
    pub provider_ui_picker_target_worker: bool,
    pub provider_ui_show_advanced: bool,
    pub provider_config_writes_in_flight: u32,
    pub(crate) provider_workbench: crate::provider_editor::ProviderWorkbenchState,
    pub mcp_servers: Vec<McpServerRow>,
    pub mcp_candidates: Vec<McpCandidateRow>,
    pub selected_mcp_servers: Vec<String>,
    pub slash_skills: Vec<SlashSkillRow>,
    pub ceo_turns: Vec<ConversationTurnEntry>,
    pub project_turns: BTreeMap<String, Vec<ConversationTurnEntry>>,
    pub session_turns: BTreeMap<String, Vec<ConversationTurnEntry>>,
    pub selected_turn_id: Option<String>,
    pub editing_turn_id: Option<String>,
    pub editing_turn_draft: String,
    pub more_menu_turn_id: Option<String>,
    pub chat_oldest_seq: BTreeMap<String, u64>,
    pub chat_latest_seq: BTreeMap<String, u64>,
    pub chat_has_more: BTreeMap<String, bool>,
    pub chat_loading_slots: BTreeSet<String>,
    pub chat_loaded_slots: BTreeSet<String>,
    pub chat_error_slots: BTreeMap<String, String>,
    pub task_details: BTreeMap<String, TaskDetailView>,
    pub task_journal_latest_seq: BTreeMap<String, u64>,
    pub agent_state_hydrated_version: BTreeMap<String, u64>,
    pub task_live_reasoning_stream: BTreeMap<String, String>,
    pub task_anomalies: BTreeMap<String, String>,
    pub active_intakes: Vec<ActiveIntakeEntry>,
    pub task_live_telemetry: BTreeMap<String, TaskLiveTelemetry>,
    pub task_runtime_status: BTreeMap<String, ha_types::AgentRuntimeStatus>,
    pub agent_runtime_status: BTreeMap<String, ha_types::AgentRuntimeStatus>,
    pub authoritative_projection: Option<ha_types::AuthoritativeStatusProjection>,
    pub authoritative_projection_version: u64,
    pub pending_submission: Option<PendingSubmissionEntry>,
    pub tickets: Vec<TicketLedgerRow>,
    pub patrol_items: Vec<PatrolStatusRow>,
    pub scheduled_patrol_counts_by_project: BTreeMap<String, usize>,
    pub scheduled_timer_counts_by_project: BTreeMap<String, usize>,
    pub design_sessions: Vec<DesignSessionRow>,
    pub allowed_paths: Vec<String>,
    pub agent_primary_path: String,
    pub agent_sandbox_mode: String,
    pub busy_input_mode: String,
    pub pending_images: Vec<(String, String)>,
    pub queued_prompts: Vec<String>,
    pub queued_prompt_items: Vec<QueuedPromptEntry>,
    pub target_task_ref: Option<TargetTaskRef>,
    pub composer_draft: String,
    pub slash_menu_open: bool,
    pub skill_menu_open: bool,
    pub voice_listening: bool,
    pub turn_user_images: BTreeMap<String, Vec<String>>,
    pub approval_items: Vec<ApprovalInboxItem>,
    pub approval_audit_advice: BTreeMap<String, ApprovalAuditAdvice>,
    pub approval_extra_meta: BTreeMap<String, ApprovalExtraMeta>,
    pub approval_multi_selected: BTreeMap<String, Vec<String>>,
    pub checkpoints: Vec<CheckpointNodeEntry>,
    pub context_layers: Vec<(String, String)>,
    pub debug_context: DebugContextSnapshot,
    pub selected_context_layer: Option<u64>,
    pub selected_context_live_msg: Option<usize>,
    pub bugs: Vec<BugLedgerItem>,
    pub auto_dispatch_status: BTreeMap<String, AutoDispatchStatusEntry>,
    pub memory_candidates: Vec<MemoryReviewItem>,
    pub stored_memories: Vec<(String, String, String)>,
    pub usage_kpis: Option<UsageStatsSummary>,
    pub stats_range: String,
    pub stats_scope: String,
    pub stats_breakdown_tab: String,
    pub stats_loading: bool,
    pub vault_entries: Vec<VaultEntryRow>,
    pub daemon_permissions: Vec<DaemonPermissionRow>,
    pub daemon_permissions_any_needs_restart: bool,
    pub safety_guard_raw_config: Option<serde_json::Value>,
    pub rsi_auto_evolve_enabled: bool,
    pub dynamic_plugins: Vec<DynamicPluginItem>,
    pub plugin_receipts: Vec<PluginReceiptItem>,
    pub self_source_repo_path: Option<String>,
    pub upgrade_inbox: Vec<UpgradeInboxItemVm>,
    pub upgrade_auto_promote_draft: BTreeMap<String, bool>,
    pub cordis_graph: Option<CordisGraphVm>,
    pub bedrock_health: Option<BedrockHealthVm>,
    pub bedrock_tunables_json: String,
    pub tech_master_mode_agents: std::collections::BTreeSet<String>,
    pub user_explicit_mode_agents: std::collections::BTreeSet<String>,
    pub android_storage_policy: AndroidStoragePolicyState,
    pub sandbox_state: PRootSandboxState,
    pub zterm_state: ZTermRemoteState,
    pub vscreen_state: VScreenStatusState,
    pub mobile_exec: MobileExecUiState,
    pub browser_state: BrowserLiveState,
    pub remote_flags: RemoteServerFlags,
    pub live_sync_enabled: bool,
    pub live_hydrating: bool,
    pub live_tasks_hydrated: bool,
    pub ui_state_hydrated: bool,
    pub ui_state_user_navigated: bool,
    pub ui_state_url_pinned: bool,
    pub ui_state_user_mutated_prefs: bool,
    pub live_base_url: String,
    pub sse_stream_url: Option<String>,
    pub bootstrap: ClientBootstrap,
    pub pending_http_effects: Vec<HostHttpEffect>,
    pub pending_bridge_commands: Vec<BridgeCommand>,
}

impl Default for UiV2AppStore {
    fn default() -> Self {
        Self::new(392)
    }
}

impl UiV2AppStore {
    pub fn task_runtime_status_for(&self, task_id: &str) -> Option<ha_types::AgentRuntimeStatus> {
        self.task_runtime_status.get(task_id).copied()
    }

    pub fn authoritative_reasoning_task_ids(&self) -> Option<std::collections::BTreeSet<&str>> {
        let proj = self.authoritative_projection.as_ref()?;
        if proj.tasks_version() < self.sse_store.last_tasks_version() {
            return None;
        }
        let mut set = std::collections::BTreeSet::new();
        for p in proj.projects().values() {
            for rt in &p.reasoning_tasks {
                if let Some(tid) = rt.task_id.as_deref().filter(|s| !s.is_empty()) {
                    set.insert(tid);
                }
            }
        }
        Some(set)
    }

    pub fn is_task_actually_working(&self, snap: &TaskSnapshot) -> bool {
        if snap.archived || snap.status.is_terminal() {
            return false;
        }
        if let Some(active_ids) = self.authoritative_reasoning_task_ids() {
            return active_ids.contains(snap.task_id.as_str());
        }
        crate::ops::is_task_runtime_actively_working(snap, self.task_runtime_status_for(&snap.task_id))
    }

    /// Single-source predicate shared by Board header, task cards, and member cards.
    pub fn is_task_board_live_working(&self, snap: &TaskSnapshot) -> bool {
        self.is_task_actually_working(snap)
    }

    pub fn is_task_online(&self, snap: &TaskSnapshot) -> bool {
        crate::ops::is_task_runtime_online(snap, self.task_runtime_status_for(&snap.task_id))
    }

    pub fn project_scheduled_count(&self, project_id: &str) -> usize {
        let key = project_id.trim();
        let patrols = self
            .scheduled_patrol_counts_by_project
            .get(key)
            .copied()
            .unwrap_or(0);
        let timers = self
            .scheduled_timer_counts_by_project
            .get(key)
            .copied()
            .unwrap_or(0);
        patrols.saturating_add(timers)
    }

    #[cfg(test)]
    pub fn new(viewport_width_px: u32) -> Self {
        Self::demo(viewport_width_px)
    }

    #[cfg(not(test))]
    pub fn new(viewport_width_px: u32) -> Self {
        Self {
            scene: PrimaryScene::CeoOriginHome,
            drawer: DrawerSheetState::new(viewport_width_px),
            active_center_tab: "session".to_string(),
            ceo_agent_key: "global:ceo".to_string(),
            active_project_id: String::new(),
            active_agent_key: "global:ceo".to_string(),
            active_session_id: ha_types::DEFAULT_MAIN_SESSION_ID.to_string(),
            sessions_by_agent: BTreeMap::new(),
            active_session_by_agent: BTreeMap::new(),
            session_filter_query: String::new(),
            pending_ingress_transfer: None,
            global_search_open: false,
            global_search_query: String::new(),
            global_search_scope: "all".to_string(),
            global_search_project_id: None,
            global_search_kind: "all".to_string(),
            global_search_include_body: false,
            global_search_hits: Vec::new(),
            global_search_loading: false,
            expanded_history_projects: BTreeSet::new(),
            search_highlight_session_id: None,
            boot_now_ms: 0,
            session_seen_at_ms: BTreeMap::new(),
            session_completed_at_ms: BTreeMap::new(),
            live_session_slots: BTreeSet::new(),
            session_seen_dirty: false,
            scope_menu_open: false,
            composer_plus_open: false,
            composer_effort_open: false,
            composer_mode_open: false,
            new_session_dialog_open: false,
            active_drill_task_id: None,
            session_subview: "interactive".to_string(),
            active_worker_focus: String::new(),
            freshness_open: false,
            debug_mode: false,
            system_danger_message: None,
            preview_target: String::new(),
            markdown_preview_title: String::new(),
            markdown_preview_content: String::new(),
            thinking_modal_task_id: None,
            startup_gate_reason: None,
            sse_store: SseDeltaStore::new(),
            conn: ClientConnectionState::default(),
            auth_issue: None,
            folds: FoldSet::new(),
            approval_selection: BatchSelection::new(),
            bug_selection: BatchSelection::new(),
            memory_selection: BatchSelection::new(),
            swarm_board_project_id: None,
            swarm_board_root_task_id: None,
            swarm_board_notes: Vec::new(),
            swarm_board_latest_by_task: BTreeMap::new(),
            board_selected_root_task_id: None,
            board_selected_node_id: None,
            board_project_filter: String::new(),
            board_comm_filter: "all".to_string(),
            board_subview: "list".to_string(),
            scroll_anchor: ScrollAnchorState::default(),
            hosts: Vec::new(),
            node_metrics: Vec::new(),
            node_registry: Vec::new(),
            active_ceo_node_id: None,
            has_active_ceo: false,
            can_mutate_global_registry: true,
            storage_pool: StoragePoolUiState::default(),
            nodes_subview: "overview".to_string(),
            nodes_filter_type: "all".to_string(),
            nodes_filter_platform: "all".to_string(),
            nodes_filter_tier: "all".to_string(),
            selected_node_id: None,
            manual_node_form_open: false,
            node_action_notice: None,
            global_agents: Vec::new(),
            workspaces: Vec::new(),
            ws_dir_browser: WorkspaceDirBrowserState::default(),
            projects: Vec::new(),
            provider_pool: Vec::new(),
            default_provider_id: String::new(),
            default_model_id: String::new(),
            default_fallback_provider: String::new(),
            default_fallback_model: String::new(),
            role_routing: BTreeMap::new(),
            project_provider_overrides: BTreeMap::new(),
            provider_model: ProviderModelViewState::default(),
            provider_ui_tab: "pool".to_string(),
            provider_ui_scope: "global".to_string(),
            provider_ui_show_more_roles: false,
            provider_ui_open_cell: None,
            provider_ui_picker_provider: String::new(),
            provider_ui_picker_target_worker: false,
            provider_ui_show_advanced: false,
            provider_config_writes_in_flight: 0,
            provider_workbench: crate::provider_editor::ProviderWorkbenchState::default(),
            mcp_servers: Vec::new(),
            mcp_candidates: Vec::new(),
            selected_mcp_servers: Vec::new(),
            slash_skills: Vec::new(),
            ceo_turns: Vec::new(),
            project_turns: BTreeMap::new(),
            session_turns: BTreeMap::new(),
            selected_turn_id: None,
            editing_turn_id: None,
            editing_turn_draft: String::new(),
            more_menu_turn_id: None,
            chat_oldest_seq: BTreeMap::new(),
            chat_latest_seq: BTreeMap::new(),
            chat_has_more: BTreeMap::new(),
            chat_loading_slots: BTreeSet::new(),
            chat_loaded_slots: BTreeSet::new(),
            chat_error_slots: BTreeMap::new(),
            task_details: BTreeMap::new(),
            task_journal_latest_seq: BTreeMap::new(),
            agent_state_hydrated_version: BTreeMap::new(),
            task_live_reasoning_stream: BTreeMap::new(),
            task_anomalies: BTreeMap::new(),
            active_intakes: Vec::new(),
            task_live_telemetry: BTreeMap::new(),
            task_runtime_status: BTreeMap::new(),
            agent_runtime_status: BTreeMap::new(),
            authoritative_projection: None,
            authoritative_projection_version: 0,
            pending_submission: None,
            tickets: Vec::new(),
            patrol_items: Vec::new(),
            scheduled_patrol_counts_by_project: BTreeMap::new(),
            scheduled_timer_counts_by_project: BTreeMap::new(),
            design_sessions: Vec::new(),
            allowed_paths: Vec::new(),
            agent_primary_path: String::new(),
            agent_sandbox_mode: String::new(),
            busy_input_mode: "steer".to_string(),
            pending_images: Vec::new(),
            queued_prompts: Vec::new(),
            queued_prompt_items: Vec::new(),
            target_task_ref: None,
            composer_draft: String::new(),
            slash_menu_open: false,
            skill_menu_open: false,
            voice_listening: false,
            turn_user_images: BTreeMap::new(),
            approval_items: Vec::new(),
            approval_audit_advice: BTreeMap::new(),
            approval_extra_meta: BTreeMap::new(),
            approval_multi_selected: BTreeMap::new(),
            checkpoints: Vec::new(),
            context_layers: Vec::new(),
            debug_context: DebugContextSnapshot::default(),
            selected_context_layer: None,
            selected_context_live_msg: None,
            bugs: Vec::new(),
            auto_dispatch_status: BTreeMap::new(),
            memory_candidates: Vec::new(),
            stored_memories: Vec::new(),
            usage_kpis: None,
            stats_range: "today".to_string(),
            stats_scope: "all".to_string(),
            stats_breakdown_tab: "model".to_string(),
            stats_loading: false,
            vault_entries: Vec::new(),
            daemon_permissions: Vec::new(),
            daemon_permissions_any_needs_restart: false,
            safety_guard_raw_config: None,
            rsi_auto_evolve_enabled: false,
            dynamic_plugins: Vec::new(),
            plugin_receipts: Vec::new(),
            self_source_repo_path: None,
            upgrade_inbox: Vec::new(),
            upgrade_auto_promote_draft: BTreeMap::new(),
            cordis_graph: None,
            bedrock_health: None,
            bedrock_tunables_json: String::new(),
            tech_master_mode_agents: std::collections::BTreeSet::new(),
            user_explicit_mode_agents: std::collections::BTreeSet::new(),
            android_storage_policy: AndroidStoragePolicyState::default(),
            sandbox_state: PRootSandboxState::default(),
            zterm_state: ZTermRemoteState::default(),
            vscreen_state: VScreenStatusState::default(),
            mobile_exec: MobileExecUiState::default(),
            browser_state: BrowserLiveState::default(),
            remote_flags: RemoteServerFlags::default(),
            live_sync_enabled: false,
            live_hydrating: false,
            live_tasks_hydrated: false,
            ui_state_hydrated: false,
            ui_state_user_navigated: false,
            ui_state_url_pinned: false,
            ui_state_user_mutated_prefs: false,
            live_base_url: String::new(),
            sse_stream_url: None,
            bootstrap: ClientBootstrap::default(),
            pending_http_effects: Vec::new(),
            pending_bridge_commands: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn demo(viewport_width_px: u32) -> Self {
        let mut conn = ClientConnectionState::default();
        if let Ok(profile) = conn.set_endpoint("100.88.14.22:10086") {
            conn.profile = profile;
        }
        conn.account_handle = "fanzhang".to_string();
        conn.connected_host_id = "mac-studio".to_string();
        conn.bearer_token = "ha_live_9f2a7c04e8b1c810".to_string();
        conn.last_probe_ok = Some(true);
        conn.last_probe_latency_ms = Some(18);

        let hosts = vec![
            DiscoveredHostNode {
                host_id: "mac-studio".to_string(),
                display_name: "Mac Studio M3 Ultra".to_string(),
                lease_role_label: "主控 active_ceo".to_string(),
                tailscale_host: "100.88.14.22".to_string(),
                lan_host: "192.168.31.18".to_string(),
                online: true,
                is_self: true,
            },
            DiscoveredHostNode {
                host_id: "win-acer".to_string(),
                display_name: "Acer Swift Windows".to_string(),
                lease_role_label: "Node Master".to_string(),
                tailscale_host: "100.88.14.39".to_string(),
                lan_host: "192.168.31.46".to_string(),
                online: true,
                is_self: false,
            },
        ];

        let global_agents = vec![
            AgentSessionEntry {
                key: "global:ceo".to_string(),
                role: "ceo".to_string(),
                name: "CEO 全局总控".to_string(),
                project_id: "global".to_string(),
            },
            AgentSessionEntry {
                key: "global:implicit".to_string(),
                role: "implicit".to_string(),
                name: "全局后台编排".to_string(),
                project_id: "global".to_string(),
            },
            AgentSessionEntry {
                key: "global:auditor".to_string(),
                role: "auditor".to_string(),
                name: "全局深度审计 Auditor".to_string(),
                project_id: "global".to_string(),
            },
        ];

        let workspaces = vec![WorkspaceEntryRow {
            id: "ws-core".to_string(),
            name: "核心底座".to_string(),
            cwd: "/Volumes/extension/code/humanagent".to_string(),
        }];

        let projects = vec![
            WorkspaceProjectEntry {
                id: "humanagent".to_string(),
                name: "HumanAgent".to_string(),
                raw_name: "HumanAgent".to_string(),
                workspace_id: "ws-core".to_string(),
                workspace_group: "核心底座".to_string(),
                host_id: "mac-studio".to_string(),
                cwd: "/Volumes/extension/code/humanagent".to_string(),
                pinned: true,
                paused: false,
                high_concurrency: true,
                max_concurrency: 4,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: true,
                auto_dispatch_idle_threshold: 10,
                auto_dispatch_cooldown_secs: 300,
                running_count: 2,
                alert_count: 1,
                explicit_agent_key: "humanagent:explicit".to_string(),
                is_self_source: false,
                agents: vec![
                    AgentSessionEntry {
                        key: "humanagent:explicit".to_string(),
                        role: "explicit".to_string(),
                        name: "交互主 Agent".to_string(),
                        project_id: "humanagent".to_string(),
                    },
                    AgentSessionEntry {
                        key: "humanagent:implicit".to_string(),
                        role: "implicit".to_string(),
                        name: "后台编排".to_string(),
                        project_id: "humanagent".to_string(),
                    },
                    AgentSessionEntry {
                        key: "humanagent:auditor".to_string(),
                        role: "auditor".to_string(),
                        name: "深度审计 Auditor".to_string(),
                        project_id: "humanagent".to_string(),
                    },
                ],
            },
            WorkspaceProjectEntry {
                id: "routecodex".to_string(),
                name: "RouteCodex V3".to_string(),
                raw_name: "RouteCodex V3".to_string(),
                workspace_id: "ws-core".to_string(),
                workspace_group: "核心底座".to_string(),
                host_id: "mac-studio".to_string(),
                cwd: "/Volumes/extension/code/routecodex".to_string(),
                pinned: true,
                paused: false,
                high_concurrency: false,
                max_concurrency: 2,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: false,
                auto_dispatch_idle_threshold: 10,
                auto_dispatch_cooldown_secs: 300,
                running_count: 1,
                alert_count: 0,
                explicit_agent_key: "routecodex:explicit".to_string(),
                is_self_source: false,
                agents: vec![AgentSessionEntry {
                    key: "routecodex:explicit".to_string(),
                    role: "explicit".to_string(),
                    name: "交互主 Agent".to_string(),
                    project_id: "routecodex".to_string(),
                }],
            },
            WorkspaceProjectEntry {
                id: "zterm".to_string(),
                name: "ZTerm 跨机终端".to_string(),
                raw_name: "ZTerm 跨机终端".to_string(),
                workspace_id: "ws-clients".to_string(),
                workspace_group: "多端客户端".to_string(),
                host_id: "win-acer".to_string(),
                cwd: "/Volumes/extension/code/zterm".to_string(),
                pinned: false,
                paused: false,
                high_concurrency: false,
                max_concurrency: 2,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: false,
                auto_dispatch_idle_threshold: 10,
                auto_dispatch_cooldown_secs: 300,
                running_count: 1,
                alert_count: 0,
                explicit_agent_key: "zterm:explicit".to_string(),
                is_self_source: false,
                agents: vec![AgentSessionEntry {
                    key: "zterm:explicit".to_string(),
                    role: "explicit".to_string(),
                    name: "交互主 Agent".to_string(),
                    project_id: "zterm".to_string(),
                }],
            },
        ];

        let mut sse_store = SseDeltaStore::new();
        for (seq, snap) in seed_default_tasks() {
            let outcome = sse_store.upsert_task_snapshot(Some(seq), snap);
            debug_assert_eq!(outcome, SseMergeOutcome::Applied);
        }

        let ceo_turns = vec![ConversationTurnEntry {
            turn_id: "ceo-turn-1".to_string(),
            seq: Some(1),
            user_prompt: "汇报跨机所有项目进度，并把待我拍板的事项整理出来".to_string(),
            timestamp_label: "03:22".to_string(),
            tool_traces: vec![
                ToolTraceItem {
                    tool_name: "board.list".to_string(),
                    target_summary: "2 台在线主机 · 3 个活跃项目".to_string(),
                    dot: DotSemantic::Normal,
                    status_text: "正常".to_string(),
                },
                ToolTraceItem {
                    tool_name: "review.verify".to_string(),
                    target_summary: "TKT-204 ReviewReceipt 校验".to_string(),
                    dot: DotSemantic::Normal,
                    status_text: "通过".to_string(),
                },
            ],
            assistant_markdown: "跨机主控 **Mac Studio** 与节点 **Acer Windows** 均在线正常：\n- `HumanAgent`：Tier 0 算子与共享小芯片单测全绿，1 项发布门禁待您在右上角 **CEO** 胶囊一次性勾选放行。".to_string(),
            deliverables: vec![PresentItem::Table {
                caption: Some("跨机项目实时脉冲".to_string()),
                headers: vec!["项目".to_string(), "驻留主机".to_string(), "门禁状态".to_string()],
                rows: vec![
                    vec!["HumanAgent".to_string(), "Mac Studio".to_string(), "算子/小芯片全绿".to_string()],
                    vec!["RouteCodex V3".to_string(), "Mac Studio".to_string(), "运行正常".to_string()],
                    vec!["ZTerm".to_string(), "Acer Windows".to_string(), "跨机直连正常".to_string()],
                ],
                status_col_idx: Some(2),
            }],
            pending_ask: None,
            conclusion_outcome: None,
            conclusion_title: String::new(),
            conclusion_summary: String::new(),
        }];

        let ha_turns = vec![ConversationTurnEntry {
            turn_id: "ha-turn-18".to_string(),
            seq: Some(18),
            user_prompt: "把 UI V2 共享小芯片组装成 7 个业务大芯片，并把交付结果发出来".to_string(),
            timestamp_label: "03:25".to_string(),
            tool_traces: vec![ToolTraceItem {
                tool_name: "exec_command".to_string(),
                target_summary: "cargo test & clippy -D warnings".to_string(),
                dot: DotSemantic::Normal,
                status_text: "0 警告".to_string(),
            }],
            assistant_markdown: "已完成 **Tier 1 共享小芯片 (`MC01`~`MC11`)** 与 **Tier 2 业务大芯片 (`C1`~`C7`)** 拼装，WASM 体积 `< 350 KB`。".to_string(),
            deliverables: vec![PresentItem::ChangesDiff {
                file_count: 21,
                net_delta_label: "+4,120 / -0 (纯 Rust crates/ha-ui)".to_string(),
            }],
            pending_ask: Some(AskUserCard {
                question: "验证 `/v2/` 并行模式完成后，是否同时将离线首屏 WASM 包同步到四端资源目录？".to_string(),
                options: vec!["同步四端离线首屏包".to_string(), "继续在 /v2/ 并行灰度验证".to_string()],
                resolved_choice: None,
            }),
            conclusion_outcome: None,
            conclusion_title: String::new(),
            conclusion_summary: String::new(),
        }];

        let mut project_turns = BTreeMap::new();
        project_turns.insert("humanagent".to_string(), ha_turns.clone());
        let mut session_turns = BTreeMap::new();
        session_turns.insert("global:ceo".to_string(), ceo_turns.clone());
        session_turns.insert("humanagent:explicit".to_string(), ha_turns);

        let approval_items = vec![
            ApprovalInboxItem {
                id: "ap-204-1".to_string(),
                ticket_id: "TKT-204".to_string(),
                project_id: "humanagent".to_string(),
                project_name: "HumanAgent".to_string(),
                issued_by: "global:ceo".to_string(),
                origin_initiator: "global:ceo".to_string(),
                is_ceo_initiated: false,
                kind_tag: "[越界写审批]".to_string(),
                title: "允许 Worker 写入 clients/shared-bridge 离线引导资源".to_string(),
                reason: "允许 Worker 写入 clients/shared-bridge 离线引导资源".to_string(),
                options: Vec::new(),
                reviewer_hint: "Reviewer 独立核验无宿主污染".to_string(),
            },
            ApprovalInboxItem {
                id: "ap-204-2".to_string(),
                ticket_id: "TKT-204".to_string(),
                project_id: "humanagent".to_string(),
                project_name: "HumanAgent".to_string(),
                issued_by: "global:ceo".to_string(),
                origin_initiator: "global:ceo".to_string(),
                is_ceo_initiated: false,
                kind_tag: "[发布门禁]".to_string(),
                title: "预备 UI V2 单二进制静态包 stage 至待生效队列".to_string(),
                reason: "预备 UI V2 单二进制静态包 stage 至待生效队列".to_string(),
                options: Vec::new(),
                reviewer_hint: "无暴力重启 · 空闲自动切换".to_string(),
            },
        ];
        let mut approval_selection = BatchSelection::new();
        approval_selection.toggle("ap-204-1");
        approval_selection.toggle("ap-204-2");

        let checkpoints = vec![
            CheckpointNodeEntry {
                ckpt_id: "ckpt-L3-current".to_string(),
                layer_label: "L3 · 当前提交存档 (Turn #18)".to_string(),
                summary: "完成 MC01-MC11 与 C1-C7 纯 Rust 声明式组装，WASM < 350KB".to_string(),
                detail: "所有状态微点严格收敛为 var(--status-success) 绿常 / var(--status-danger) 红异，0 蓝色点。".to_string(),
                abandoned_branch: false,
                lesson_note: None,
            },
            CheckpointNodeEntry {
                ckpt_id: "ckpt-L2-abandoned".to_string(),
                layer_label: "L2 · 已废弃分支 (Turn #11 · 失败教训留存)".to_string(),
                summary: "尝试在构建期修改冻结 CHIP_REGISTRY 引发门禁阻断".to_string(),
                detail: "并行期挂载在 /v2/ 走 ha-ui 内部 UiCircuit2/UiCircuit3 强类型管线。".to_string(),
                abandoned_branch: true,
                lesson_note: Some("避免无 Red->Bug->Green 收据触碰冻结注册表".to_string()),
            },
        ];

        let bugs = vec![
            BugLedgerItem {
                id: "BUG-101".to_string(),
                severity: "P0".to_string(),
                title: "旧版 JS 整树 innerHTML 刷新导致手机端九宫格输入法丢焦点".to_string(),
                source_note: "Auditor 巡检 · 由 O01 DomPatch 根治".to_string(),
                dispatched: false,
            },
            BugLedgerItem {
                id: "BUG-102".to_string(),
                severity: "P1".to_string(),
                title: "四端离线配网界面重复手写 URL 补端口规则且偶发不一致".to_string(),
                source_note: "Auditor 巡检 · 由 MC10 EndpointAccountChip 统一".to_string(),
                dispatched: false,
            },
            BugLedgerItem {
                id: "BUG-103".to_string(),
                severity: "P2".to_string(),
                title: "Task 卡片动作条在流内、Board 与 Tickets 三处存在状态漂移".to_string(),
                source_note: "Reviewer 复盘 · 由 MC07 TaskActionStripChip 收敛".to_string(),
                dispatched: false,
            },
        ];

        let memory_candidates = vec![MemoryReviewItem {
            id: "mem-01".to_string(),
            scope_tag: "[全局视觉约束]".to_string(),
            title: "全界面纯黑白灰无彩主调，仅用 6px 绿点表示正常、红点表示异常，禁用蓝色点".to_string(),
            reviewer_verdict: "Reviewer 核验通过 · 建议晋升长期记忆".to_string(),
            dot: DotSemantic::Normal,
        }];
        let mut memory_selection = BatchSelection::new();
        memory_selection.toggle("mem-01");

        Self {
            scene: PrimaryScene::CeoOriginHome,
            drawer: DrawerSheetState::new(viewport_width_px),
            active_center_tab: "session".to_string(),
            ceo_agent_key: "global:ceo".to_string(),
            active_project_id: "humanagent".to_string(),
            active_agent_key: "global:ceo".to_string(),
            active_session_id: ha_types::DEFAULT_MAIN_SESSION_ID.to_string(),
            sessions_by_agent: BTreeMap::new(),
            active_session_by_agent: BTreeMap::new(),
            session_filter_query: String::new(),
            pending_ingress_transfer: None,
            global_search_open: false,
            global_search_query: String::new(),
            global_search_scope: "all".to_string(),
            global_search_project_id: None,
            global_search_kind: "all".to_string(),
            global_search_include_body: false,
            global_search_hits: Vec::new(),
            global_search_loading: false,
            expanded_history_projects: BTreeSet::new(),
            search_highlight_session_id: None,
            boot_now_ms: 0,
            session_seen_at_ms: BTreeMap::new(),
            session_completed_at_ms: BTreeMap::new(),
            live_session_slots: BTreeSet::new(),
            session_seen_dirty: false,
            scope_menu_open: false,
            composer_plus_open: false,
            composer_effort_open: false,
            composer_mode_open: false,
            new_session_dialog_open: false,
            active_drill_task_id: None,
            session_subview: "interactive".to_string(),
            active_worker_focus: String::new(),
            freshness_open: false,
            debug_mode: false,
            system_danger_message: None,
            preview_target: String::new(),
            markdown_preview_title: String::new(),
            markdown_preview_content: String::new(),
            thinking_modal_task_id: None,
            startup_gate_reason: None,
            sse_store,
            conn,
            auth_issue: None,
            folds: FoldSet::new(),
            approval_selection,
            bug_selection: BatchSelection::new(),
            memory_selection,
            swarm_board_project_id: None,
            swarm_board_root_task_id: None,
            swarm_board_notes: Vec::new(),
            swarm_board_latest_by_task: BTreeMap::new(),
            board_selected_root_task_id: None,
            board_selected_node_id: None,
            board_project_filter: String::new(),
            board_comm_filter: "all".to_string(),
            board_subview: "list".to_string(),
            scroll_anchor: ScrollAnchorState::default(),
            hosts,
            node_metrics: Vec::new(),
            node_registry: Vec::new(),
            active_ceo_node_id: None,
            has_active_ceo: false,
            can_mutate_global_registry: true,
            storage_pool: StoragePoolUiState::default(),
            nodes_subview: "overview".to_string(),
            nodes_filter_type: "all".to_string(),
            nodes_filter_platform: "all".to_string(),
            nodes_filter_tier: "all".to_string(),
            selected_node_id: None,
            manual_node_form_open: false,
            node_action_notice: None,
            global_agents,
            workspaces,
            ws_dir_browser: WorkspaceDirBrowserState::default(),
            projects,
            provider_pool: Vec::new(),
            default_provider_id: String::new(),
            default_model_id: String::new(),
            default_fallback_provider: String::new(),
            default_fallback_model: String::new(),
            role_routing: BTreeMap::new(),
            project_provider_overrides: BTreeMap::new(),
            provider_model: ProviderModelViewState::default(),
            provider_ui_tab: "pool".to_string(),
            provider_ui_scope: "global".to_string(),
            provider_ui_show_more_roles: false,
            provider_ui_open_cell: None,
            provider_ui_picker_provider: String::new(),
            provider_ui_picker_target_worker: false,
            provider_ui_show_advanced: false,
            provider_config_writes_in_flight: 0,
            provider_workbench: crate::provider_editor::ProviderWorkbenchState::default(),
            mcp_servers: Vec::new(),
            mcp_candidates: Vec::new(),
            selected_mcp_servers: Vec::new(),
            slash_skills: Vec::new(),
            ceo_turns,
            project_turns,
            session_turns,
            selected_turn_id: None,
            editing_turn_id: None,
            editing_turn_draft: String::new(),
            more_menu_turn_id: None,
            chat_oldest_seq: BTreeMap::new(),
            chat_latest_seq: BTreeMap::new(),
            chat_has_more: BTreeMap::new(),
            chat_loading_slots: BTreeSet::new(),
            chat_loaded_slots: BTreeSet::new(),
            chat_error_slots: BTreeMap::new(),
            task_details: BTreeMap::new(),
            task_journal_latest_seq: BTreeMap::new(),
            agent_state_hydrated_version: BTreeMap::new(),
            task_live_reasoning_stream: BTreeMap::new(),
            task_anomalies: BTreeMap::new(),
            active_intakes: Vec::new(),
            task_live_telemetry: BTreeMap::new(),
            task_runtime_status: BTreeMap::new(),
            agent_runtime_status: BTreeMap::new(),
            authoritative_projection: None,
            authoritative_projection_version: 0,
            pending_submission: None,
            tickets: Vec::new(),
            patrol_items: Vec::new(),
            scheduled_patrol_counts_by_project: BTreeMap::new(),
            scheduled_timer_counts_by_project: BTreeMap::new(),
            design_sessions: Vec::new(),
            allowed_paths: Vec::new(),
            agent_primary_path: String::new(),
            agent_sandbox_mode: String::new(),
            busy_input_mode: "steer".to_string(),
            pending_images: Vec::new(),
            queued_prompts: vec!["顺便验证 release-tiny 下 ha_ui.wasm 体积小于 350KB".to_string()],
            queued_prompt_items: vec![QueuedPromptEntry {
                id: "demo-qp-1".to_string(),
                text: "顺便验证 release-tiny 下 ha_ui.wasm 体积小于 350KB".to_string(),
            }],
            target_task_ref: None,
            composer_draft: String::new(),
            slash_menu_open: false,
            skill_menu_open: false,
            voice_listening: false,
            turn_user_images: BTreeMap::new(),
            approval_items,
            approval_audit_advice: BTreeMap::new(),
            approval_extra_meta: BTreeMap::new(),
            approval_multi_selected: BTreeMap::new(),
            checkpoints,
            context_layers: Vec::new(),
            debug_context: DebugContextSnapshot::default(),
            selected_context_layer: None,
            selected_context_live_msg: None,
            bugs,
            auto_dispatch_status: BTreeMap::new(),
            memory_candidates,
            stored_memories: Vec::new(),
            usage_kpis: None,
            stats_range: "today".to_string(),
            stats_scope: "all".to_string(),
            stats_breakdown_tab: "model".to_string(),
            stats_loading: false,
            vault_entries: Vec::new(),
            daemon_permissions: Vec::new(),
            daemon_permissions_any_needs_restart: false,
            safety_guard_raw_config: None,
            rsi_auto_evolve_enabled: false,
            dynamic_plugins: Vec::new(),
            plugin_receipts: Vec::new(),
            self_source_repo_path: None,
            upgrade_inbox: Vec::new(),
            upgrade_auto_promote_draft: BTreeMap::new(),
            cordis_graph: None,
            bedrock_health: None,
            bedrock_tunables_json: String::new(),
            tech_master_mode_agents: std::collections::BTreeSet::new(),
            user_explicit_mode_agents: std::collections::BTreeSet::new(),
            android_storage_policy: AndroidStoragePolicyState::default(),
            sandbox_state: PRootSandboxState::default(),
            zterm_state: ZTermRemoteState::default(),
            vscreen_state: VScreenStatusState::default(),
            mobile_exec: MobileExecUiState::default(),
            browser_state: BrowserLiveState::default(),
            remote_flags: RemoteServerFlags::default(),
            live_sync_enabled: false,
            live_hydrating: false,
            live_tasks_hydrated: false,
            ui_state_hydrated: false,
            ui_state_user_navigated: false,
            ui_state_url_pinned: false,
            ui_state_user_mutated_prefs: false,
            live_base_url: String::new(),
            sse_stream_url: None,
            bootstrap: ClientBootstrap::default(),
            pending_http_effects: Vec::new(),
            pending_bridge_commands: Vec::new(),
        }
    }

    pub fn active_project(&self) -> Option<&WorkspaceProjectEntry> {
        self.projects.iter().find(|p| p.id == self.active_project_id)
    }

    pub fn self_source_project(&self) -> Option<&WorkspaceProjectEntry> {
        self.projects.iter().find(|p| p.is_self_source)
    }

    pub fn pending_upgrade_request_count(&self) -> usize {
        self.upgrade_inbox
            .iter()
            .filter(|item| item.status == "pendingApproval")
            .count()
    }

    /// Canonical key owner for interactive mode (`Normal` vs `TechMaster`).
    /// Both `<project>:explicit` and legacy `<project>:tech_master` map to `<project>:explicit`.
    pub fn canonical_interactive_mode_key(agent_key: &str) -> Option<String> {
        let ak = agent_key.trim();
        if ak.eq_ignore_ascii_case("global:ceo") {
            Some("global:ceo".to_string())
        } else if ak.ends_with(":explicit") {
            Some(ak.to_string())
        } else if let Some(prefix) = ak.strip_suffix(":tech_master") {
            let clean = prefix.trim();
            (!clean.is_empty()).then(|| format!("{clean}:explicit"))
        } else {
            None
        }
    }

    /// Single authoritative read exit for interactive TechMaster mode of any agent key.
    pub fn is_tech_master_mode_for_agent(&self, agent_key: &str) -> bool {
        let ak = agent_key.trim();
        if ak.ends_with(":tech_master") {
            return true;
        }
        Self::canonical_interactive_mode_key(ak)
            .is_some_and(|canon| self.tech_master_mode_agents.contains(&canon))
    }

    pub fn is_tech_master_mode_active(&self) -> bool {
        self.is_tech_master_mode_for_agent(&self.active_agent_key)
    }

    /// Single authoritative write entry for interactive TechMaster mode.
    pub fn set_interactive_mode_for_agent(&mut self, agent_key: &str, enabled: bool) -> bool {
        let Some(canon) = Self::canonical_interactive_mode_key(agent_key) else {
            return false;
        };
        let changed = if enabled {
            self.tech_master_mode_agents.insert(canon)
        } else {
            self.tech_master_mode_agents.remove(&canon)
        };
        self.provider_ui_picker_target_worker = false;
        self.provider_model.picker_target_worker = false;
        self.sync_active_provider_model_from_scope();
        changed
    }

    /// Reconciles TechMaster interactive mode from live running root tasks so the composer
    /// mode & model always match the running task even if `ui-state.json` had not saved it yet.
    /// Never overrides an explicit manual toggle performed by the user in this page session.
    pub fn reconcile_interactive_mode_from_live_tasks(&mut self) {
        let mut live_by_agent: BTreeMap<String, Vec<bool>> = BTreeMap::new();
        for t in self.sse_store.tasks().values() {
            if t.archived
                || t.status.is_terminal()
                || t.parent_task_id.is_some()
                || t.subagent_role.is_some()
                || t.interactive_mode != Some(ha_types::InteractiveMode::TechMaster)
            {
                continue;
            }
            let Some(ak) = t.agent_key.as_deref() else {
                continue;
            };
            let Some(canon) = Self::canonical_interactive_mode_key(ak) else {
                continue;
            };
            let active_sid = self
                .active_session_by_agent
                .get(&canon)
                .map(String::as_str)
                .unwrap_or(self.active_session_id.as_str());
            let matches_sid = t
                .session_id
                .as_deref()
                .map(str::trim)
                .is_none_or(|sid| sid.is_empty() || sid == active_sid);
            live_by_agent
                .entry(canon)
                .or_default()
                .push(matches_sid);
        }
        let mut changed = false;
        for (canon, entries) in live_by_agent {
            if self.user_explicit_mode_agents.contains(&canon)
                || self.tech_master_mode_agents.contains(&canon)
            {
                continue;
            }
            if entries.len() == 1 || entries.iter().any(|m| *m) {
                self.tech_master_mode_agents.insert(canon);
                changed = true;
            }
        }
        if changed {
            self.sync_active_provider_model_from_scope_preserving_picker();
        }
    }

    pub fn resolved_active_provider_id_and_model(&self) -> Option<(String, String)> {
        let route = crate::provider_routing::resolve_active_provider_route(self);
        if route.provider_id.is_empty() || !route.pool_matched {
            return None;
        }
        Some((route.provider_id, route.model))
    }

    pub fn resolve_active_provider_scope(&self) -> UiV2ProviderScope {
        let has_non_global_project = !self.active_project_id.trim().is_empty()
            && !self.active_project_id.eq_ignore_ascii_case("global");
        let is_ceo_session = !self.active_agent_key.trim().is_empty()
            && (self.active_agent_key == self.ceo_agent_key
                || self.active_agent_key.eq_ignore_ascii_case("global:ceo"))
            || self.active_project_id.eq_ignore_ascii_case("global");
        let is_tech_master_active = self.is_tech_master_mode_active();
        appsdk_table_engine::find_rule(UI_V2_PROVIDER_SCOPE_TABLE, |r| {
            r.has_non_global_project == has_non_global_project
                && r.is_ceo_session == is_ceo_session
                && r.is_tech_master_active == is_tech_master_active
        })
        .expect("unique UI_V2_PROVIDER_SCOPE_TABLE rule")
        .expect("UI_V2_PROVIDER_SCOPE_TABLE is exhaustive")
        .scope
    }

    pub fn is_provider_picker_browsing(&self) -> bool {
        (self.drawer.drawer_open
            && matches!(
                self.drawer.drawer_kind,
                DrawerKind::ModelPicker | DrawerKind::ComposerInject
            ))
            || self
                .provider_ui_open_cell
                .as_ref()
                .is_some_and(|(kind, _)| crate::wire_tables::is_provider_model_or_fallback_cell_kind(kind))
    }

    /// Synchronizes `provider_model.{active_provider, active_model, quota_*, project_override_enabled}`
    /// from the single authoritative [`crate::provider_routing::resolve_active_provider_route`] exit.
    pub fn sync_active_provider_model_from_scope(&mut self) {
        self.sync_active_provider_model_from_scope_inner(true);
    }

    /// Same as [`Self::sync_active_provider_model_from_scope`], but keeps the user's current
    /// left-column provider cursor intact while a provider/model picker is open.
    pub fn sync_active_provider_model_from_scope_preserving_picker(&mut self) {
        self.sync_active_provider_model_from_scope_inner(false);
    }

    fn sync_active_provider_model_from_scope_inner(&mut self, reset_picker_cursor: bool) {
        let route = crate::provider_routing::resolve_active_provider_route(self);
        self.provider_model.project_override_enabled = route.is_project_override;
        self.provider_model.worker_follows_manager = route.worker_follows_manager;
        self.provider_model.worker_provider = route.worker_provider_id.clone();
        self.provider_model.worker_model = route.worker_model.clone();
        self.provider_model.worker_effort = route.worker_effort;
        self.provider_model.effective_worker_effort = route.effective_worker_effort;
        self.provider_model.active_scope_label = route.active_scope_label.to_string();
        self.provider_model.picker_target_worker = self.provider_ui_picker_target_worker;
        self.provider_model.active_effort = route.explicit_effort;
        self.provider_model.effective_effort = route.effective_effort;
        if route.unconfigured {
            self.provider_model.active_provider = route.provider_label;
            self.provider_model.active_model.clear();
            self.provider_model.active_protocol.clear();
            self.provider_model.quota_summary = route.quota_summary;
            self.provider_model.quota_healthy = route.quota_healthy;
            return;
        }
        if route.pool_matched {
            self.provider_model.active_provider = route.provider_label;
            self.provider_model.active_protocol = route.protocol;
            if !route.model.is_empty() {
                self.provider_model.active_model = route.model;
            }
            self.provider_model.quota_summary = route.quota_summary;
            self.provider_model.quota_healthy = route.quota_healthy;
            let picker_valid = !self.provider_ui_picker_provider.trim().is_empty()
                && self
                    .provider_pool
                    .iter()
                    .any(|p| p.enabled && p.id == self.provider_ui_picker_provider);
            if reset_picker_cursor || !self.is_provider_picker_browsing() || !picker_valid {
                self.provider_ui_picker_provider = if self.provider_ui_picker_target_worker
                    && !route.worker_follows_manager
                    && !route.worker_provider_id.is_empty()
                {
                    route.worker_provider_id
                } else {
                    route.provider_id
                };
            }
        } else if !route.provider_id.is_empty() {
            self.provider_model.active_provider = route.provider_label;
            if !route.model.is_empty() {
                self.provider_model.active_model = route.model;
            }
        }
    }

    /// Resolves a readable project display name without leaking raw `proj-xxxx` IDs.
    pub fn project_display_name(
        &self,
        project_id: Option<&str>,
        agent_key: Option<&str>,
    ) -> String {
        let lookup_by_id = |raw_id: &str| -> Option<String> {
            let clean = raw_id.trim();
            if clean.is_empty() {
                return None;
            }
            if clean == "global" {
                return Some("全局总控".to_string());
            }
            self.projects
                .iter()
                .find(|p| p.id == clean)
                .map(|p| p.name.trim())
                .filter(|n| !n.is_empty())
                .map(str::to_string)
        };

        if let Some(pid) = parse_gate::first_non_empty(&[project_id.as_deref()]) {
            if let Some(name) = lookup_by_id(pid) {
                return name;
            }
            if !pid.starts_with("proj-") {
                return pid.to_string();
            }
        }
        if let Some(prefix) = ha_types::actor_project_attribution([agent_key], ha_types::is_global_project) {
            if let Some(name) = lookup_by_id(prefix) {
                return name;
            }
            if !prefix.starts_with("proj-") {
                return prefix.to_string();
            }
        } else if agent_key.is_some_and(|k| k.trim().starts_with("global:")) {
            return "全局总控".to_string();
        }
        "当前项目".to_string()
    }

    /// Resolves a readable role label for `agent_key` from metadata or `AGENT_ROLE_DISPLAY_TABLE`.
    pub fn role_display_for_agent(&self, agent_key: &str) -> String {
        let clean = agent_key.trim();
        if clean.is_empty() {
            return "协作成员".to_string();
        }
        if clean == self.ceo_agent_key || clean == "global:ceo" {
            return "CEO 全局总控".to_string();
        }
        let matched = self
            .global_agents
            .iter()
            .chain(self.projects.iter().flat_map(|p| p.agents.iter()))
            .find(|a| a.key == clean);
        if let Some(entry) = matched {
            if let Some(row) = resolve_role_display_row(&entry.role) {
                return row.display_label.to_string();
            }
            if !entry.name.trim().is_empty() {
                return entry.name.trim().to_string();
            }
            if !entry.role.trim().is_empty() {
                return resolve_role_display_label(&entry.role).to_string();
            }
        }
        resolve_role_display_label(clean).to_string()
    }

    /// Formats a session title as `"CEO 全局总控"` or `"<ProjectName> · <RoleLabel>"`.
    pub fn session_display_label(&self, agent_key: &str) -> String {
        let clean = agent_key.trim();
        if clean == self.ceo_agent_key || clean == "global:ceo" {
            return "CEO 全局总控".to_string();
        }
        let proj = self.project_display_name(None, Some(clean));
        let role = self.role_display_for_agent(clean);
        format!("{proj} · {role}")
    }

    /// Keeps the sidebar folder of the currently selected project expanded so the active
    /// session stays visible after navigation.
    fn reveal_active_project_fold(&mut self) {
        if self.scene == PrimaryScene::CeoOriginHome {
            return;
        }
        let pid = self.active_project_id.trim().to_string();
        if !pid.is_empty() && pid != "global" {
            self.folds.open(format!("space_proj:{pid}"));
        }
    }

    /// Syncs the active project/agent scope with the drilled task so the top bar and sidebar
    /// reflect the task's real owner instead of whatever scope was active before.
    pub fn sync_drill_task_scope(&mut self, task_id: &str) {
        let clean_tid = task_id.trim();
        if clean_tid.is_empty() {
            return;
        }
        let detail = self.task_details.get(clean_tid);
        let mut project_id = detail
            .and_then(|d| d.project_id.as_deref())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
        let mut agent_key = detail
            .and_then(|d| d.agent_key.as_deref())
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string);
        if project_id.is_none() || agent_key.is_none() {
            if let Some(snap) = self.sse_store.get_task(clean_tid) {
                let actor_keys = [
                    snap.agent_key.as_deref(),
                    snap.current_owner.as_deref(),
                    snap.creator_id.as_deref(),
                ];
                if project_id.is_none() {
                    project_id = ha_types::evaluate_task_project_scope(
                        "",
                        snap.project_id.as_deref(),
                        &actor_keys,
                    )
                    .effective_project_id;
                }
                if agent_key.is_none() {
                    agent_key = actor_keys
                        .into_iter()
                        .flatten()
                        .map(str::trim)
                        .find(|k| !k.is_empty())
                        .map(str::to_string);
                }
            }
        }
        if let Some(ak) = agent_key {
            self.active_agent_key = ak;
        }
        if let Some(pid) = project_id {
            self.active_project_id = ha_types::canonical_project_id(&pid).to_string();
        }
        if self.active_agent_key == self.ceo_agent_key {
            self.active_project_id = "global".to_string();
        }
        self.reveal_active_project_fold();
    }

    /// Checks whether `snap` belongs to `project_id` via `ha_types::shared_task_in_project_scope`.
    pub fn task_belongs_to_project(&self, snap: &TaskSnapshot, project_id: &str) -> bool {
        ha_types::shared_task_in_project_scope(snap, project_id)
    }

    /// Walks `parent_task_id` / `task-` `creator_id` (max depth 16, cycle-safe) and returns
    /// the owning `:tech_master` agent key if `snap` is a direct TechMaster session task or child.
    pub fn resolve_isolated_tech_master_owner(&self, snap: &TaskSnapshot) -> Option<String> {
        let tasks = self.sse_store.tasks();
        let mut cur = Some(snap);
        let mut visited: Vec<&str> = Vec::new();
        for _ in 0..16 {
            let node = cur?;
            let tid = node.task_id.as_str();
            if !tid.is_empty() {
                if visited.contains(&tid) {
                    break;
                }
                visited.push(tid);
            }
            for raw in [
                node.agent_key.as_deref(),
                node.current_owner.as_deref(),
                node.creator_id.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                let ak = raw.trim();
                if ha_types::ConsoleAgentRole::from_agent_key(ak)
                    == ha_types::ConsoleAgentRole::TechMaster
                {
                    return Some(ak.to_string());
                }
            }
            let next_id = node
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    node.creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| s.starts_with("task-"))
                });
            cur = next_id.and_then(|id| tasks.get(id));
        }
        None
    }

    /// Returns true only when `project_id` renders an isolated TechMaster session lane
    /// (self-source projects). On normal projects TechMaster shares the `:explicit` session.
    pub fn project_has_isolated_tech_master_lane(&self, project_id: &str) -> bool {
        let target = project_id.trim();
        !target.is_empty()
            && self
                .projects
                .iter()
                .any(|p| p.id == target && p.is_self_source)
    }

    pub fn is_isolated_tech_master_task(&self, snap: &TaskSnapshot) -> bool {
        self.resolve_isolated_tech_master_owner(snap).is_some()
    }

    pub fn task_belongs_to_tech_master_session(&self, snap: &TaskSnapshot, tm_key: &str) -> bool {
        let target = tm_key.trim();
        if target.is_empty() {
            return false;
        }
        if snap.agent_key.as_deref() == Some(target)
            || snap.current_owner.as_deref() == Some(target)
            || snap.creator_id.as_deref() == Some(target)
        {
            return true;
        }
        let tasks = self.sse_store.tasks();
        let mut cur = snap;
        let mut visited: Vec<&str> = Vec::new();
        for _ in 0..16 {
            let tid = cur.task_id.as_str();
            if !tid.is_empty() {
                if visited.contains(&tid) {
                    break;
                }
                visited.push(tid);
            }
            let next_id = cur
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    cur.creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| s.starts_with("task-"))
                });
            let Some(anc) = next_id.and_then(|id| tasks.get(id)) else {
                break;
            };
            if anc.agent_key.as_deref() == Some(target)
                || anc.current_owner.as_deref() == Some(target)
                || anc.creator_id.as_deref() == Some(target)
            {
                return true;
            }
            cur = anc;
        }
        false
    }

    pub fn task_has_ancestor_owned_by(&self, snap: &TaskSnapshot, owner_key: &str) -> bool {
        let target = owner_key.trim();
        if target.is_empty() {
            return false;
        }
        if snap.creator_id.as_deref().map(str::trim) == Some(target) {
            return true;
        }
        let tasks = self.sse_store.tasks();
        let mut cur = snap;
        let mut visited: Vec<&str> = Vec::new();
        for _ in 0..16 {
            let tid = cur.task_id.as_str();
            if !tid.is_empty() {
                if visited.contains(&tid) {
                    break;
                }
                visited.push(tid);
            }
            let next_id = cur
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    cur.creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| s.starts_with("task-"))
                });
            let Some(anc) = next_id.and_then(|id| tasks.get(id)) else {
                break;
            };
            if anc.agent_key.as_deref() == Some(target)
                || anc.current_owner.as_deref() == Some(target)
                || anc.creator_id.as_deref().map(str::trim) == Some(target)
            {
                return true;
            }
            cur = anc;
        }
        false
    }

    pub fn task_belongs_to_session_lane(
        &self,
        snap: &TaskSnapshot,
        agent_key: &str,
        project_id: &str,
    ) -> bool {
        let ak = agent_key.trim();
        let pid = project_id.trim();
        if ak.is_empty() {
            return false;
        }
        let is_direct_actor_match =
            snap.agent_key.as_deref() == Some(ak) || snap.current_owner.as_deref() == Some(ak);
        let own_role = snap
            .agent_key
            .as_deref()
            .map(ha_types::ConsoleAgentRole::from_agent_key);
        let is_live_memory =
            own_role == Some(ha_types::ConsoleAgentRole::Memory) && snap.status.is_live();
        let is_internal_bg_role = matches!(
            own_role,
            Some(
                ha_types::ConsoleAgentRole::Auditor
                    | ha_types::ConsoleAgentRole::Memory
                    | ha_types::ConsoleAgentRole::Patrol
            )
        );
        if ak == self.ceo_agent_key || ak == "global:ceo" {
            let non_global_proj = snap
                .project_id
                .as_deref()
                .map(str::trim)
                .is_some_and(|p| !p.is_empty() && !ha_types::is_global_project(p));
            let non_global_actor = [snap.agent_key.as_deref(), snap.current_owner.as_deref()]
                .into_iter()
                .flatten()
                .map(|k| ha_types::project_id_from_agent_key(k.trim()))
                .any(|p| !p.is_empty() && !ha_types::is_global_project(p));
            if non_global_proj || non_global_actor || (is_internal_bg_role && !is_live_memory) {
                return false;
            }
            return is_direct_actor_match
                || is_live_memory
                || self.task_has_ancestor_owned_by(snap, ak);
        }
        if ak.ends_with(":tech_master") {
            return self.task_belongs_to_tech_master_session(snap, ak);
        }
        if ak.ends_with(":explicit") {
            let belongs_proj = if !pid.is_empty() {
                self.task_belongs_to_project(snap, pid)
            } else {
                is_direct_actor_match
            };
            if !belongs_proj {
                return false;
            }
            if is_direct_actor_match || is_live_memory {
                return true;
            }
            let effective_pid = if !pid.is_empty() {
                pid
            } else {
                ha_types::project_id_from_agent_key(ak)
            };
            if !self.project_has_isolated_tech_master_lane(effective_pid) {
                return !is_internal_bg_role;
            }
            let has_explicit_ancestor = self.task_has_ancestor_owned_by(snap, ak);
            return (has_explicit_ancestor || !self.is_isolated_tech_master_task(snap))
                && !is_internal_bg_role;
        }
        is_direct_actor_match
    }

    pub fn resolve_task_session_id(&self, snap: &TaskSnapshot) -> String {
        let mut cur = snap;
        let mut visited = std::collections::HashSet::new();
        for _ in 0..16 {
            if let Some(sid) = cur
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return ha_types::normalize_session_id(Some(sid));
            }
            if !visited.insert(cur.task_id.as_str()) {
                break;
            }
            let Some(parent_id) = cur
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                break;
            };
            let Some(parent) = self.sse_store.get_task(parent_id) else {
                break;
            };
            cur = parent;
        }
        ha_types::DEFAULT_MAIN_SESSION_ID.to_string()
    }

    pub fn task_belongs_to_session(
        &self,
        snap: &TaskSnapshot,
        agent_key: &str,
        project_id: &str,
        session_id: &str,
    ) -> bool {
        if !self.task_belongs_to_session_lane(snap, agent_key, project_id) {
            return false;
        }
        let ak = agent_key.trim();
        if self.is_ceo_agent_key(ak) || self.is_multi_session_agent_key(ak) {
            let target_sid = ha_types::normalize_session_id(Some(session_id));
            return self.resolve_task_session_id(snap) == target_sid;
        }
        true
    }

    /// Strict session-lane filter keeping `global:ceo`, `<project>:explicit`,
    /// `<project>:tech_master`, and internal roles completely independent.
    pub fn task_belongs_to_active_session_lane(&self, snap: &TaskSnapshot) -> bool {
        if self.scene == PrimaryScene::CeoOriginHome {
            return self.task_belongs_to_session(
                snap,
                &self.ceo_agent_key,
                "global",
                &self.active_session_id,
            );
        }
        self.task_belongs_to_session(
            snap,
            &self.active_agent_key,
            &self.active_project_id,
            &self.active_session_id,
        )
    }

    /// Resolves `(used_tokens, limit_tokens, pct)` for the currently focused execution:
    /// prefers live `task_live_telemetry.last_request_input_tokens` for the focused drill/worker
    /// or latest live own root task, falling back to `provider_model.context_used_tokens`.
    pub fn resolve_active_context_usage(&self) -> (u64, u64, u64) {
        let fallback_used = u64::from(self.provider_model.context_used_tokens);
        let fallback_limit = u64::from(self.provider_model.context_limit_tokens);
        let target_tid = if self.scene == PrimaryScene::ImplicitReadonlyDrill {
            self.active_drill_task_id.as_deref()
        } else if self.session_subview == "workers" && !self.active_worker_focus.is_empty() {
            Some(self.active_worker_focus.as_str())
        } else {
            let pid = self.active_project_id.as_str();
            let ak_str = self.active_agent_key.as_str();
            let sid = self.active_session_id.as_str();
            let is_ceo = self.is_ceo_agent_key(ak_str);
            self.sse_store
                .tasks()
                .values()
                .filter(|t| {
                    t.status.is_live()
                        && !t.archived
                        && t.parent_task_id.is_none()
                        && t.subagent_role.is_none()
                        && (t.agent_key.as_deref() == Some(ak_str)
                            || t.current_owner.as_deref() == Some(ak_str))
                        && if is_ceo {
                            true
                        } else {
                            self.task_belongs_to_session(t, ak_str, pid, sid)
                        }
                })
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.as_str())
        };
        let (used, limit) = target_tid
            .and_then(|tid| self.task_live_telemetry.get(tid))
            .filter(|tele| tele.last_request_input_tokens > 0)
            .map(|tele| {
                let win = if tele.context_window_tokens > 0 {
                    tele.context_window_tokens
                } else {
                    fallback_limit
                };
                (tele.last_request_input_tokens, win)
            })
            .unwrap_or((fallback_used, fallback_limit));
        let pct = if limit == 0 {
            0
        } else {
            (used.saturating_mul(100) / limit).min(100)
        };
        (used, limit, pct)
    }

    pub fn session_has_live_execution(&self, agent_key: &str, session_id: &str) -> bool {
        let ak = agent_key.trim();
        if ak.is_empty() {
            return false;
        }
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        let pid = if self.is_ceo_agent_key(ak) {
            "global"
        } else {
            ha_types::project_id_from_agent_key(ak)
        };
        if self.sse_store.tasks().values().any(|t| {
            self.is_task_actually_working(t)
                && self.task_belongs_to_session(t, ak, pid, &target_sid)
        }) {
            return true;
        }
        if self.active_intakes.iter().any(|it| {
            it.agent_key == ak
                && ha_types::normalize_session_id(Some(&it.session_id)) == target_sid
        }) {
            return true;
        }
        self.pending_submission.as_ref().is_some_and(|p| {
            p.agent_key == ak
                && ha_types::normalize_session_id(Some(&p.session_id)) == target_sid
        })
    }

    pub fn count_waiting_online_tasks_for_session(
        &self,
        project_id: &str,
        endpoint_agent_key: &str,
        session_id: &str,
    ) -> usize {
        self.sse_store
            .tasks()
            .values()
            .filter(|t| {
                self.task_belongs_to_session(t, endpoint_agent_key, project_id, session_id)
                    && self.is_task_online(t)
                    && !self.is_task_actually_working(t)
            })
            .count()
    }

    pub fn owning_sidebar_session_slot(&self, snap: &TaskSnapshot) -> Option<String> {
        let sid = self.resolve_task_session_id(snap);
        let bucket_opt = crate::ops::resolve_online_task_project_bucket(self, snap);
        let ak = match bucket_opt {
            None => {
                if self.ceo_agent_key.trim().is_empty() {
                    "global:ceo".to_string()
                } else {
                    self.ceo_agent_key.clone()
                }
            }
            Some(pid) => {
                let explicit_ak = format!("{pid}:explicit");
                if self.project_has_isolated_tech_master_lane(pid)
                    && self.is_isolated_tech_master_task(snap)
                    && !self.task_has_ancestor_owned_by(snap, &explicit_ak)
                {
                    format!("{pid}:tech_master")
                } else {
                    explicit_ak
                }
            }
        };
        Some(ha_types::effective_session_slot_key(&ak, Some(&sid)))
    }

    pub fn count_working_workers_for_session(
        &self,
        project_id: &str,
        endpoint_agent_key: &str,
        session_id: &str,
    ) -> usize {
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        self.sse_store
            .tasks()
            .values()
            .filter(|t| {
                self.task_belongs_to_session(t, endpoint_agent_key, project_id, session_id)
                    && self.is_task_actually_working(t)
                    && self.resolve_task_session_id(t) == target_sid
            })
            .count()
    }

    pub fn count_pending_approvals_for_session(
        &self,
        project_id: &str,
        endpoint_agent_key: &str,
        session_id: &str,
        is_main: bool,
    ) -> usize {
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        let endpoint_is_tm = ha_types::ConsoleAgentRole::from_agent_key(endpoint_agent_key)
            == ha_types::ConsoleAgentRole::TechMaster;
        self.approvals_for_project(project_id)
            .into_iter()
            .filter(|it| {
                if let Some(task) = self.sse_store.get_task(&it.id) {
                    self.task_belongs_to_session(task, endpoint_agent_key, project_id, session_id)
                        && self.resolve_task_session_id(task) == target_sid
                } else {
                    let approval_is_tm =
                        ha_types::ConsoleAgentRole::from_agent_key(&it.origin_initiator)
                            == ha_types::ConsoleAgentRole::TechMaster
                            || ha_types::ConsoleAgentRole::from_agent_key(&it.issued_by)
                                == ha_types::ConsoleAgentRole::TechMaster;
                    is_main && approval_is_tm == endpoint_is_tm
                }
            })
            .count()
    }

    pub fn intake_belongs_to_active_session(&self, intake: &ActiveIntakeEntry) -> bool {
        let target_sid = ha_types::normalize_session_id(Some(&self.active_session_id));
        if ha_types::normalize_session_id(Some(&intake.session_id)) != target_sid {
            return false;
        }
        intake.agent_key == self.active_agent_key
            || (intake.agent_key.is_empty()
                && self.active_agent_key.ends_with(":explicit")
                && !self.active_project_id.is_empty()
                && intake.project_id.as_deref() == Some(self.active_project_id.as_str()))
            || (self.scene == PrimaryScene::CeoOriginHome
                && intake.agent_key.is_empty()
                && intake
                    .project_id
                    .as_deref()
                    .is_none_or(ha_types::is_global_project))
    }

    pub fn pending_submission_for_active_session(&self) -> Option<&PendingSubmissionEntry> {
        let target_sid = ha_types::normalize_session_id(Some(&self.active_session_id));
        self.pending_submission.as_ref().filter(|p| {
            p.agent_key == self.active_agent_key
                && ha_types::normalize_session_id(Some(&p.session_id)) == target_sid
        })
    }

    /// Single source of truth for whether a project currently has any live execution (explicit,
    /// worker, running_count, session.has_live_task, active intake, or pending submission).
    pub fn project_has_live_execution(&self, project_id: &str) -> bool {
        let target = project_id.trim();
        if target.is_empty() {
            return false;
        }
        if self
            .authoritative_projection
            .as_ref()
            .and_then(|p| p.projects().get(target))
            .is_some_and(|p| !p.reasoning_tasks.is_empty())
        {
            return true;
        }
        if self
            .projects
            .iter()
            .find(|p| p.id == target)
            .is_some_and(|p| p.running_count > 0)
        {
            return true;
        }
        if self
            .sse_store
            .tasks()
            .values()
            .any(|t| self.task_belongs_to_project(t, target) && self.is_task_actually_working(t))
        {
            return true;
        }
        let explicit_ak = format!("{target}:explicit");
        let prefix = format!("{target}:");
        if !self.live_tasks_hydrated
            && self
                .sessions_by_agent
                .get(&explicit_ak)
                .is_some_and(|ss| ss.iter().any(|s| !s.archived && s.has_live_task))
        {
            return true;
        }
        if self.active_intakes.iter().any(|it| {
            it.project_id.as_deref() == Some(target)
                || it.agent_key == explicit_ak
                || it.agent_key.starts_with(&prefix)
        }) {
            return true;
        }
        self.pending_submission
            .as_ref()
            .is_some_and(|p| p.agent_key == explicit_ak || p.agent_key.starts_with(&prefix))
    }

    /// Parses epoch ms/secs or RFC3339/ISO-8601 UTC/offset timestamps into Unix epoch milliseconds.
    pub fn parse_timestamp_ms(raw: &str) -> Option<i64> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if let Ok(n) = s.parse::<i64>() {
            return if n >= 1_000_000_000_000 {
                Some(n)
            } else if n >= 1_000_000_000 {
                Some(n.saturating_mul(1000))
            } else {
                None
            };
        }
        let bytes = s.as_bytes();
        if bytes.len() < 19 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
            return None;
        }
        let sep = bytes[10];
        if sep != b'T' && sep != b't' && sep != b' ' {
            return None;
        }
        let parse_digits = |start: usize, len: usize| -> Option<i64> {
            let slice = s.get(start..start + len)?;
            slice.parse::<i64>().ok()
        };
        let year = parse_digits(0, 4)?;
        let month = parse_digits(5, 2)?;
        let day = parse_digits(8, 2)?;
        let hour = parse_digits(11, 2)?;
        let min = parse_digits(14, 2)?;
        let sec = parse_digits(17, 2)?;
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || min > 59
            || sec > 60
        {
            return None;
        }
        let mut idx = 19;
        let mut millis = 0i64;
        if bytes.get(idx) == Some(&b'.') {
            idx += 1;
            let mut place = 100i64;
            while let Some(&b) = bytes.get(idx) {
                if !b.is_ascii_digit() {
                    break;
                }
                if place > 0 {
                    millis += i64::from(b - b'0') * place;
                    place /= 10;
                }
                idx += 1;
            }
        }
        let offset_secs: i64 = match bytes.get(idx) {
            None | Some(b'Z') | Some(b'z') => 0,
            Some(&sign_b @ (b'+' | b'-')) => {
                let sign = if sign_b == b'+' { 1i64 } else { -1i64 };
                let oh = parse_digits(idx + 1, 2)?;
                let om_start = if bytes.get(idx + 3) == Some(&b':') {
                    idx + 4
                } else {
                    idx + 3
                };
                let om = parse_digits(om_start, 2).unwrap_or(0);
                sign * (oh * 3600 + om * 60)
            }
            _ => return None,
        };
        // Howard Hinnant's days_from_civil (proleptic Gregorian calendar).
        let y = year - if month <= 2 { 1 } else { 0 };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = month + if month > 2 { -3 } else { 9 };
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        let total_secs = days
            .saturating_mul(86_400)
            .saturating_add(hour * 3600 + min * 60 + sec)
            .saturating_sub(offset_secs);
        Some(total_secs.saturating_mul(1000).saturating_add(millis))
    }

    pub fn update_clock_ms(&mut self, now_ms: Option<i64>) {
        if let Some(ms) = now_ms.filter(|&m| m > 0) {
            self.boot_now_ms = self.boot_now_ms.max(ms);
        }
    }

    pub fn hydrate_session_seen_map(
        &mut self,
        now_ms: Option<i64>,
        seen_map: BTreeMap<String, i64>,
    ) {
        self.update_clock_ms(now_ms);
        for (slot, ts) in seen_map {
            let clean = slot.trim();
            if !clean.is_empty() && ts > 0 {
                let entry = self.session_seen_at_ms.entry(clean.to_string()).or_insert(0);
                if ts > *entry {
                    *entry = ts;
                }
            }
        }
    }

    pub fn mark_session_seen(&mut self, agent_key: &str, session_id: &str) {
        let ak = agent_key.trim();
        if ak.is_empty() {
            return;
        }
        let sid = ha_types::normalize_session_id(Some(session_id));
        let slot = ha_types::effective_session_slot_key(ak, Some(&sid));
        let mut latest_ms = self.boot_now_ms;
        if let Some(&comp) = self.session_completed_at_ms.get(&slot) {
            latest_ms = latest_ms.max(comp);
        }
        if let Some(list) = self.sessions_by_agent.get(ak) {
            if let Some(s) = list.iter().find(|s| s.session_id == sid) {
                if let Some(ms) = Self::parse_timestamp_ms(&s.updated_at) {
                    latest_ms = latest_ms.max(ms);
                }
            }
        }
        let seen_ts = latest_ms.max(1);
        let prev = self.session_seen_at_ms.get(&slot).copied().unwrap_or(0);
        if seen_ts > prev {
            self.session_seen_at_ms.insert(slot, seen_ts);
            self.session_seen_dirty = true;
        }
    }

    pub fn sync_session_completion_watermarks(&mut self) {
        let mut current_live: BTreeSet<String> = BTreeSet::new();
        if !self.live_tasks_hydrated {
            for (ak, list) in &self.sessions_by_agent {
                for s in list {
                    if !s.archived && s.has_live_task {
                        current_live.insert(ha_types::effective_session_slot_key(
                            ak,
                            Some(&s.session_id),
                        ));
                    }
                }
            }
        }
        let active_tasks: Vec<(Option<String>, String, String, ha_types::TaskStatus, String, bool, bool)> = self
            .sse_store
            .tasks()
            .values()
            .filter(|t| !t.archived)
            .filter_map(|t| {
                let ak = t
                    .agent_key
                    .as_deref()
                    .or(t.current_owner.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                let sid = self.resolve_task_session_id(t);
                let owner_slot = self.owning_sidebar_session_slot(t);
                let is_root = t.parent_task_id.is_none() && t.subagent_role.is_none();
                let online = self.is_task_online(t) || self.is_task_actually_working(t);
                Some((owner_slot, ak, sid, t.status, t.updated_at.clone(), is_root, online))
            })
            .collect();
        for (owner_slot, ak, sid, status, updated_at, is_root, online) in active_tasks {
            let slot = ha_types::effective_session_slot_key(&ak, Some(&sid));
            if online {
                if let Some(os) = owner_slot {
                    current_live.insert(os);
                }
                current_live.insert(slot.clone());
            }
            if is_root && status == TaskStatus::Succeeded {
                if let Some(ts) = Self::parse_timestamp_ms(&updated_at) {
                    let entry = self.session_completed_at_ms.entry(slot).or_insert(0);
                    if ts > *entry {
                        *entry = ts;
                    }
                }
            }
        }

        let active_visible_slot = (self.active_center_tab != "board")
            .then(|| self.active_session_slot_key());
        let finished_slots: Vec<String> = self
            .live_session_slots
            .difference(&current_live)
            .cloned()
            .collect();
        for slot in finished_slots {
            let (ak, sid) = match slot.split_once('#') {
                Some((a, s)) => (a, s),
                None => (slot.as_str(), ha_types::DEFAULT_MAIN_SESSION_ID),
            };
            if active_visible_slot.as_deref() == Some(slot.as_str()) {
                self.mark_session_seen(ak, sid);
            } else {
                let prev = self.session_completed_at_ms.get(&slot).copied().unwrap_or(0);
                let seen = self.session_seen_at_ms.get(&slot).copied().unwrap_or(0);
                let next = self
                    .boot_now_ms
                    .saturating_add(1)
                    .max(prev.saturating_add(1))
                    .max(seen.saturating_add(1))
                    .max(1);
                self.session_completed_at_ms.insert(slot.clone(), next);
                if let Some((pid, _)) = ak.split_once(':') {
                    if !pid.is_empty() && pid != "global" {
                        self.folds.clear_collapsed(&format!("space_proj:{pid}"));
                    }
                }
            }
        }
        self.live_session_slots = current_live;
    }

    pub fn session_has_unreviewed_completion(
        &self,
        agent_key: &str,
        session_id: &str,
        updated_at: &str,
        preview: &str,
        is_live: bool,
        is_active: bool,
    ) -> bool {
        if is_live || is_active || session_id.starts_with("tkt-") {
            return false;
        }
        let slot = ha_types::effective_session_slot_key(agent_key, Some(session_id));
        let tracked = self.session_completed_at_ms.get(&slot).copied();
        let fallback_ts = (!preview.trim().is_empty())
            .then(|| Self::parse_timestamp_ms(updated_at))
            .flatten();
        let Some(comp_ms) = tracked.into_iter().chain(fallback_ts).max() else {
            return false;
        };
        match self.session_seen_at_ms.get(&slot).copied() {
            Some(seen) => comp_ms > seen,
            // No persisted read watermark yet (first boot after upgrade / never-opened session):
            // treat everything completed before this boot as already reviewed so startup never
            // floods the sidebar with unread dots. Only completions tracked after boot surface.
            None => self.boot_now_ms > 0 && comp_ms > self.boot_now_ms,
        }
    }

    pub fn project_has_unreviewed_completion(&self, project_id: &str) -> bool {
        let target = project_id.trim();
        if target.is_empty() || target == "global" {
            return false;
        }
        let explicit_ak = format!("{target}:explicit");
        let sessions = self.sessions_by_agent.get(&explicit_ak);
        if let Some(list) = sessions {
            for s in list {
                if s.archived {
                    continue;
                }
                let is_live = (!self.live_tasks_hydrated && s.has_live_task)
                    || self.session_has_live_execution(&explicit_ak, &s.session_id)
                    || self.count_waiting_online_tasks_for_session(
                        target,
                        &explicit_ak,
                        &s.session_id,
                    ) > 0;
                let is_active = self.active_agent_key == explicit_ak
                    && self.active_session_id == s.session_id
                    && self.active_center_tab != "board";
                if self.session_has_unreviewed_completion(
                    &explicit_ak,
                    &s.session_id,
                    &s.updated_at,
                    &s.last_message_preview,
                    is_live,
                    is_active,
                ) {
                    return true;
                }
            }
        } else {
            let main_sid = ha_types::DEFAULT_MAIN_SESSION_ID;
            let is_live = self.session_has_live_execution(&explicit_ak, main_sid)
                || self.count_waiting_online_tasks_for_session(target, &explicit_ak, main_sid)
                    > 0;
            let is_active = self.active_agent_key == explicit_ak
                && self.active_session_id == main_sid
                && self.active_center_tab != "board";
            if self.session_has_unreviewed_completion(
                &explicit_ak,
                main_sid,
                "",
                "",
                is_live,
                is_active,
            ) {
                return true;
            }
        }
        false
    }

    /// Single source of truth for default expansion of `space_proj:<id>` in the Space Index tree.
    /// Folders remain collapsed by default unless they have live execution, pending approvals,
    /// alerts, or a recent unreviewed completion.
    pub fn is_space_project_default_open(&self, project_id: &str) -> bool {
        let target = project_id.trim();
        if target.is_empty() {
            return false;
        }
        if self.scene != PrimaryScene::CeoOriginHome
            && self.active_project_id.trim().eq_ignore_ascii_case(target)
        {
            return true;
        }
        if self.project_has_live_execution(target)
            || !self.approvals_for_project(target).is_empty()
            || self.project_has_unreviewed_completion(target)
        {
            return true;
        }
        if self
            .projects
            .iter()
            .find(|p| p.id == target)
            .is_some_and(|p| p.alert_count > 0)
        {
            return true;
        }
        self.sse_store.tasks().values().any(|t| {
            self.task_belongs_to_project(t, target)
                && is_task_currently_active(t)
                && self.task_runtime_status_for(&t.task_id)
                    != Some(ha_types::AgentRuntimeStatus::Offline)
        })
    }

    pub fn active_session_slot_key(&self) -> String {
        ha_types::effective_session_slot_key(
            &self.active_agent_key,
            Some(&self.active_session_id),
        )
    }

    pub fn is_ceo_agent_key(&self, agent_key: &str) -> bool {
        agent_key == self.ceo_agent_key || agent_key.eq_ignore_ascii_case("global:ceo")
    }

    pub fn is_multi_session_agent_key(&self, agent_key: &str) -> bool {
        let role_seg = agent_key.rsplit(':').next().unwrap_or("").to_ascii_lowercase();
        crate::wire_tables::is_multi_session_role_segment_wire(&role_seg)
    }

    pub fn default_session_id_for_agent(&self, _agent_key: &str) -> String {
        ha_types::DEFAULT_MAIN_SESSION_ID.to_string()
    }

    pub fn effective_global_search_project_id(&self) -> Option<&str> {
        self.global_search_project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let active = self.active_project_id.trim();
                (!active.is_empty()).then_some(active)
            })
    }

    pub fn sessions_for_agent(&self, agent_key: &str) -> Vec<ChatSessionSummary> {
        if let Some(raw) = self.sessions_by_agent.get(agent_key) {
            return raw.iter().filter(|s| !s.archived).cloned().collect();
        }
        vec![ChatSessionSummary {
            session_id: ha_types::DEFAULT_MAIN_SESSION_ID.to_string(),
            title: "主会话".to_string(),
            is_main: true,
            is_sub_session: false,
            has_live_task: false,
            accepts_external_ingress: true,
            last_message_preview: String::new(),
            updated_at: String::new(),
            archived: false,
        }]
    }

    pub fn turns_for_active_session(&self) -> &[ConversationTurnEntry] {
        let slot_key = self.active_session_slot_key();
        if let Some(list) = self.session_turns.get(&slot_key) {
            return list.as_slice();
        }
        if !ha_types::is_main_session_id(&self.active_session_id) {
            return &[];
        }
        if self.active_agent_key == self.ceo_agent_key || self.active_agent_key == "global:ceo" {
            return self.ceo_turns.as_slice();
        }
        if self.active_agent_key.ends_with(":explicit") {
            return self
                .project_turns
                .get(&self.active_project_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
        }
        &[]
    }

    pub fn is_active_chat_loading(&self) -> bool {
        if !self.live_sync_enabled {
            return false;
        }
        let slot_key = self.active_session_slot_key();
        self.live_hydrating
            || self.chat_loading_slots.contains(&slot_key)
            || (!self.chat_loaded_slots.contains(&slot_key)
                && !self.chat_error_slots.contains_key(&slot_key)
                && self.turns_for_active_session().is_empty())
    }

    pub fn active_chat_error(&self) -> Option<&str> {
        let slot_key = self.active_session_slot_key();
        self.chat_error_slots.get(&slot_key).map(String::as_str)
    }

    pub fn is_approval_for_project(&self, item: &ApprovalInboxItem, project_id: &str) -> bool {
        let target = project_id.trim();
        if target.is_empty() {
            return false;
        }
        if item.project_id == target {
            return true;
        }
        if let Some(proj) = self.projects.iter().find(|p| p.id == target) {
            if !proj.name.is_empty()
                && (item.project_name == proj.name || item.project_id == proj.name)
            {
                return true;
            }
        }
        false
    }

    pub fn synthesize_approval_from_task(&self, snap: &TaskSnapshot) -> Option<ApprovalInboxItem> {
        if !crate::ops::is_human_decision_required(snap) {
            return None;
        }
        let project_id = snap
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                ha_types::actor_project_attribution(
                    [snap.agent_key.as_deref(), snap.current_owner.as_deref()],
                    ha_types::is_global_project,
                )
                .map(str::to_string)
            })
            .unwrap_or_else(|| "global".to_string());
        let project_name = self.project_display_name(Some(&project_id), snap.agent_key.as_deref());
        let ticket_id = snap
            .ticket_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "LIVE".to_string());
        let ask_options: Vec<String> = snap
            .pending_ask
            .as_ref()
            .map(|pa| {
                pa.options
                    .iter()
                    .map(|o| o.label.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        if let Some(ref ap) = snap
            .pending_approval
            .as_ref()
            .filter(|a| a.requires_human || a.current_approver.trim() == "human")
        {
            let kind_tag = if ap.kind == ha_types::ApprovalKind::Permission {
                "[权限审批]".to_string()
            } else {
                "[请示裁决]".to_string()
            };
            let reason = if !ap.reason.trim().is_empty() {
                ap.reason.clone()
            } else {
                snap.waiting_question
                    .clone()
                    .unwrap_or_else(|| snap.title.clone())
            };
            let issued_by = if !ap.requested_by.trim().is_empty() {
                ap.requested_by.clone()
            } else {
                snap.agent_key.clone().unwrap_or_default()
            };
            let origin_initiator = if !ap.origin_initiator.trim().is_empty() {
                ap.origin_initiator.clone()
            } else {
                issued_by.clone()
            };
            let reviewer_hint = self.session_display_label(&issued_by);
            return Some(ApprovalInboxItem {
                id: snap.task_id.clone(),
                ticket_id,
                project_id: project_id.clone(),
                project_name,
                issued_by,
                origin_initiator,
                is_ceo_initiated: ha_types::is_global_project(&project_id),
                kind_tag,
                title: snap.title.clone(),
                reason,
                options: ask_options,
                reviewer_hint,
            });
        }

        let reason = snap
            .pending_ask
            .as_ref()
            .map(|pa| pa.question.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| snap.waiting_question.clone())
            .unwrap_or_else(|| snap.title.clone());
        let issued_by = snap
            .pending_ask
            .as_ref()
            .and_then(|pa| pa.asked_by.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_default();
        let origin_initiator = snap
            .creator_id
            .clone()
            .filter(|s| !s.trim().is_empty() && !s.starts_with("task-"))
            .unwrap_or_else(|| issued_by.clone());
        let reviewer_hint = self.session_display_label(&issued_by);
        Some(ApprovalInboxItem {
            id: snap.task_id.clone(),
            ticket_id,
            project_id: project_id.clone(),
            project_name,
            issued_by,
            origin_initiator,
            is_ceo_initiated: ha_types::is_global_project(&project_id),
            kind_tag: "[请示确认]".to_string(),
            title: snap.title.clone(),
            reason,
            options: ask_options,
            reviewer_hint,
        })
    }

    pub fn synthesized_and_inbox_approvals(&self) -> Vec<ApprovalInboxItem> {
        let mut out: Vec<ApprovalInboxItem> = self
            .approval_items
            .iter()
            .filter(|it| {
                self.sse_store
                    .get_task(&it.id)
                    .is_none_or(|t| !t.archived && crate::ops::is_human_decision_required(t))
            })
            .cloned()
            .collect();
        for item in &mut out {
            if item.options.is_empty() {
                if let Some(pa) = self
                    .sse_store
                    .get_task(&item.id)
                    .and_then(|t| t.pending_ask.as_ref())
                {
                    item.options = pa
                        .options
                        .iter()
                        .map(|o| o.label.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
        }
        for snap in self.sse_store.tasks().values() {
            if !snap.archived && !out.iter().any(|it| it.id == snap.task_id) {
                if let Some(synth) = self.synthesize_approval_from_task(snap) {
                    out.push(synth);
                }
            }
        }
        out
    }

    pub fn approvals_for_project(&self, project_id: &str) -> Vec<ApprovalInboxItem> {
        self.synthesized_and_inbox_approvals()
            .into_iter()
            .filter(|it| self.is_approval_for_project(it, project_id))
            .collect()
    }

    pub fn ceo_scoped_approvals(&self) -> Vec<ApprovalInboxItem> {
        self.synthesized_and_inbox_approvals()
            .into_iter()
            .filter(|it| ha_types::is_global_project(&it.project_id))
            .collect()
    }


    pub fn total_projected_approval_count(&self) -> usize {
        self.synthesized_and_inbox_approvals().len()
    }

    pub fn active_scene_approvals(&self) -> Vec<ApprovalInboxItem> {
        match self.scene {
            PrimaryScene::ProjectExplicitSession => {
                let ak = self.active_agent_key.as_str();
                let proj_approvals = self.approvals_for_project(&self.active_project_id);
                if ak.ends_with(":tech_master") {
                    proj_approvals
                        .into_iter()
                        .filter(|it| {
                            it.origin_initiator == ak
                                || it.issued_by == ak
                                || self
                                    .sse_store
                                    .get_task(&it.id)
                                    .is_some_and(|t| self.task_belongs_to_tech_master_session(t, ak))
                        })
                        .collect()
                } else if ak.ends_with(":explicit") {
                    proj_approvals
                        .into_iter()
                        .filter(|it| {
                            ha_types::ConsoleAgentRole::from_agent_key(&it.origin_initiator)
                                != ha_types::ConsoleAgentRole::TechMaster
                                && ha_types::ConsoleAgentRole::from_agent_key(&it.issued_by)
                                    != ha_types::ConsoleAgentRole::TechMaster
                                && self
                                    .sse_store
                                    .get_task(&it.id)
                                    .is_none_or(|t| !self.is_isolated_tech_master_task(t))
                        })
                        .collect()
                } else {
                    proj_approvals
                }
            }
            PrimaryScene::CeoOriginHome => self.ceo_scoped_approvals(),
            PrimaryScene::ImplicitReadonlyDrill => {
                let pid = self.active_project_id.trim();
                if !pid.is_empty() && !ha_types::is_global_project(pid) {
                    self.approvals_for_project(pid)
                } else {
                    self.ceo_scoped_approvals()
                }
            }
        }
    }

    pub fn ceo_pending_approval_count(&self) -> usize {
        self.ceo_scoped_approvals().len()
    }


    fn is_task_ceo_or_global_scoped(t: &TaskSnapshot) -> bool {
        let non_global_actor_proj = [t.agent_key.as_deref(), t.current_owner.as_deref()]
            .into_iter()
            .flatten()
            .map(|k| ha_types::project_id_from_agent_key(k.trim()))
            .any(|p| !p.is_empty() && !ha_types::is_global_project(p));
        let explicit_non_global_proj = t
            .project_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|p| !p.is_empty() && !ha_types::is_global_project(p));
        if explicit_non_global_proj || non_global_actor_proj {
            // Human approvals belonging to a concrete local project NEVER escalate ownership to CEO.
            if t.pending_approval.as_ref().is_some_and(|ap| ap.requires_human) {
                return false;
            }
            if t.agent_key.as_deref().is_some_and(ha_types::is_ceo_agent)
                || t.current_owner.as_deref().is_some_and(ha_types::is_ceo_agent)
                || t.creator_id.as_deref().is_some_and(ha_types::is_ceo_agent)
            {
                return true;
            }
            return t.pending_approval.as_ref().is_some_and(|ap| {
                ha_types::is_ceo_agent(&ap.origin_initiator)
                    || ha_types::is_ceo_agent(&ap.current_approver)
            });
        }
        true
    }

    pub fn ceo_pulse_dot(&self) -> DotSemantic {
        if self.remote_flags.global_paused
            || self.remote_flags.restarting_freeze
            || self.ceo_pending_approval_count() > 0
            || self.startup_gate_reason.is_some()
        {
            return DotSemantic::Abnormal;
        }
        let ceo_tasks = self
            .sse_store
            .tasks()
            .values()
            .filter(|t| Self::is_task_ceo_or_global_scoped(t));
        let (task_dot, _) = aggregate_ceo_pulse(ceo_tasks, self.remote_flags.global_paused);
        if task_dot == DotSemantic::Abnormal {
            DotSemantic::Abnormal
        } else {
            DotSemantic::Normal
        }
    }

    pub(crate) fn is_transient_fold_key(key: &str) -> bool {
        key == "composer_more"
            || key.starts_with("proj_menu:")
            || key.starts_with("live_tile:")
            || key.starts_with("live_stream:")
            || key.starts_with("live_turn_steps:")
            || key.starts_with("live_thinking:")
    }

    fn collapse_live_folds(&mut self) {
        self.folds.close_with_prefix("live_tile:");
        self.folds.close_with_prefix("live_stream:");
        self.folds.close_with_prefix("live_turn_steps:");
        self.folds.close_with_prefix("live_thinking:");
    }

    fn close_transient_popovers(&mut self) {
        self.scope_menu_open = false;
        self.composer_plus_open = false;
        self.composer_effort_open = false;
        self.composer_mode_open = false;
        self.new_session_dialog_open = false;
        self.slash_menu_open = false;
        self.skill_menu_open = false;
        self.freshness_open = false;
        self.provider_ui_open_cell = None;
        self.folds.close("composer_more");
        self.folds.close_with_prefix("proj_menu:");
    }

    pub fn apply_action(&mut self, action: UiV2Action) -> Result<Vec<DomPatch>, String> {
        let mut patches = Vec::new();
        match action {
            UiV2Action::Boot { viewport_width_px } => {
                *self = Self::new(viewport_width_px);
            }
            UiV2Action::Resize { viewport_width_px } => {
                self.drawer.viewport_width_px = viewport_width_px;
            }
            UiV2Action::Route { action_key } => {
                let row = resolve_ui_v2_route(&action_key)
                    .ok_or_else(|| format!("未注册的 UI V2 路由动作: `{action_key}`"))?;
                match row.target {
                    RouteTarget::Scene(sc) => {
                        self.scene = sc;
                        self.active_center_tab = "session".to_string();
                        self.session_subview = "interactive".to_string();
                        self.active_worker_focus.clear();
                        if sc != PrimaryScene::ImplicitReadonlyDrill {
                            self.active_drill_task_id = None;
                        }
                        if sc == PrimaryScene::CeoOriginHome {
                            let ceo_key = self.ceo_agent_key.clone();
                            if self.active_agent_key != ceo_key {
                                self.queued_prompt_items.clear();
                                self.queued_prompts.clear();
                                self.target_task_ref = None;
                                self.pending_submission = None;
                            }
                            self.active_agent_key = ceo_key.clone();
                            self.active_session_id = ha_types::DEFAULT_MAIN_SESSION_ID.to_string();
                            live_sync::on_session_selected(self, &ceo_key);
                        } else if sc == PrimaryScene::ProjectExplicitSession {
                            let ak = self
                                .active_project()
                                .map(|p| p.explicit_agent_key.clone())
                                .filter(|k| !k.is_empty())
                                .unwrap_or_else(|| format!("{}:explicit", self.active_project_id));
                            if self.active_agent_key != ak {
                                self.queued_prompt_items.clear();
                                self.queued_prompts.clear();
                                self.target_task_ref = None;
                                self.pending_submission = None;
                            }
                            self.active_agent_key = ak.clone();
                            self.active_session_id = self.default_session_id_for_agent(&ak);
                            let pid = self.active_project_id.clone();
                            live_sync::on_project_selected(self, &pid, &ak);
                        }
                        if self.drawer.viewport_width_px < crate::ops::DESKTOP_DOCK_BREAKPOINT_PX {
                            self.drawer.close_overlays();
                        }
                        self.ui_state_user_navigated = true;
                        live_sync::on_ui_state_changed(self);
                    }
                    RouteTarget::LeftSpaceIndex => {
                        self.drawer.toggle_left_space_sheet();
                        self.ui_state_user_mutated_prefs = true;
                        live_sync::on_ui_state_changed(self);
                    }
                    RouteTarget::Drawer { kind, panel_tab } => {
                        if kind == DrawerKind::ProjectOrGlobalPanel && !panel_tab.is_empty() {
                            return self.apply_action(UiV2Action::OpenPanel {
                                panel_tab: panel_tab.to_string(),
                            });
                        }
                        if !panel_tab.is_empty() {
                            self.drawer.active_panel_tab = panel_tab.to_string();
                            live_sync::on_panel_opened(self, panel_tab);
                        }
                        if matches!(
                            kind,
                            DrawerKind::ComposerInject
                                | DrawerKind::ModelPicker
                                | DrawerKind::McpPicker
                                | DrawerKind::AllowedPaths
                        ) {
                            if matches!(kind, DrawerKind::ModelPicker | DrawerKind::ComposerInject) {
                                self.provider_ui_picker_target_worker = false;
                                self.sync_active_provider_model_from_scope();
                                live_sync::queue_providers_if_needed(self);
                            }
                            live_sync::on_composer_inject_opened(self);
                        }
                        if kind == DrawerKind::ContextLayers {
                            live_sync::on_context_drawer_opened(self);
                        }
                        if kind == DrawerKind::MobileExec {
                            live_sync::on_mobile_exec_opened(self);
                        }
                        self.close_transient_popovers();
                        self.drawer.open_drawer(kind, false);
                    }
                    RouteTarget::Settings(layer) => {
                        self.close_transient_popovers();
                        self.drawer.open_settings(layer);
                        live_sync::on_settings_opened(self);
                    }
                }
            }
            UiV2Action::SelectProject { project_id } => {
                let clean_id = project_id.trim();
                if clean_id.is_empty() {
                    return Err("project_id 不能为空".to_string());
                }
                if clean_id == "global" {
                    let ceo_key = self.ceo_agent_key.clone();
                    return self.apply_action(UiV2Action::SelectSession { agent_key: ceo_key });
                }
                let explicit_ak = match self.projects.iter().find(|p| p.id == clean_id) {
                    Some(p) => p.explicit_agent_key.clone(),
                    None if !self.live_sync_enabled => {
                        return Err(format!("未知项目 `{clean_id}`"));
                    }
                    None => format!("{clean_id}:explicit"),
                };
                self.active_project_id = clean_id.to_string();
                self.remote_flags.status_error_notice = None;
                self.remote_flags.status_notice = None;
                self.collapse_live_folds();
                self.folds.open(format!("space_proj:{clean_id}"));
                if self.active_agent_key != explicit_ak {
                    self.queued_prompt_items.clear();
                    self.queued_prompts.clear();
                    self.target_task_ref = None;
                    self.pending_submission = None;
                }
                self.active_agent_key = explicit_ak.clone();
                self.active_session_id = self.default_session_id_for_agent(&explicit_ak);
                self.mark_session_seen(&explicit_ak, &self.active_session_id.clone());
                self.scene = PrimaryScene::ProjectExplicitSession;
                self.active_center_tab = "session".to_string();
                self.session_subview = "interactive".to_string();
                self.active_worker_focus.clear();
                self.active_drill_task_id = None;
                self.board_selected_root_task_id = None;
                self.board_selected_node_id = None;
                self.board_project_filter.clear();
                self.selected_turn_id = None;
                self.editing_turn_id = None;
                self.editing_turn_draft.clear();
                self.more_menu_turn_id = None;
                self.close_transient_popovers();
                self.sync_active_provider_model_from_scope();
                live_sync::on_project_selected(self, clean_id, &explicit_ak);
                self.ui_state_user_navigated = true;
                live_sync::on_ui_state_changed(self);
                let _decision = self.scroll_anchor.jump_to_bottom();
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_DOCK_BREAKPOINT_PX
                    || self.drawer.drawer_kind == DrawerKind::GlobalWorkers
                {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::SelectSession { agent_key } => {
                let clean_ak = agent_key.trim();
                if clean_ak.is_empty() {
                    return Err("agent_key 不能为空".to_string());
                }
                if self.active_agent_key != clean_ak {
                    self.queued_prompt_items.clear();
                    self.queued_prompts.clear();
                    self.target_task_ref = None;
                    self.pending_submission = None;
                }
                self.active_agent_key = clean_ak.to_string();
                if clean_ak.ends_with(":tech_master") {
                    let _ = self.set_interactive_mode_for_agent(clean_ak, true);
                }
                self.remote_flags.status_error_notice = None;
                self.remote_flags.status_notice = None;
                self.active_session_id = self.default_session_id_for_agent(clean_ak);
                self.mark_session_seen(clean_ak, &self.active_session_id.clone());
                self.close_transient_popovers();
                self.collapse_live_folds();
                self.active_center_tab = "session".to_string();
                self.session_subview = "interactive".to_string();
                self.active_worker_focus.clear();
                self.active_drill_task_id = None;
                self.board_selected_root_task_id = None;
                self.board_selected_node_id = None;
                self.board_project_filter.clear();
                self.selected_turn_id = None;
                self.editing_turn_id = None;
                self.editing_turn_draft.clear();
                self.more_menu_turn_id = None;
                if clean_ak == self.ceo_agent_key {
                    self.active_project_id = "global".to_string();
                    self.scene = PrimaryScene::CeoOriginHome;
                } else {
                    if let Some((proj_prefix, _)) = clean_ak.split_once(':') {
                        if proj_prefix != "global"
                            && (self.live_sync_enabled
                                || self.projects.iter().any(|p| p.id == proj_prefix))
                        {
                            self.active_project_id = proj_prefix.to_string();
                        }
                    }
                    self.scene = PrimaryScene::ProjectExplicitSession;
                }
                self.sync_active_provider_model_from_scope();
                self.reveal_active_project_fold();
                live_sync::on_session_selected(self, clean_ak);
                self.ui_state_user_navigated = true;
                live_sync::on_ui_state_changed(self);
                let _decision = self.scroll_anchor.jump_to_bottom();
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_THREE_COL_BREAKPOINT_PX
                    || self.drawer.drawer_kind == DrawerKind::GlobalWorkers
                {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::SelectChatSession {
                agent_key,
                session_id,
            } => {
                let clean_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                let sid = ha_types::normalize_session_id(Some(&session_id));
                self.active_agent_key = clean_ak.clone();
                if clean_ak.ends_with(":tech_master") {
                    let _ = self.set_interactive_mode_for_agent(&clean_ak, true);
                }
                self.remote_flags.status_error_notice = None;
                self.remote_flags.status_notice = None;
                self.active_session_id = sid.clone();
                self.mark_session_seen(&clean_ak, &sid);
                self.close_transient_popovers();
                self.collapse_live_folds();
                if !self.is_ceo_agent_key(&clean_ak) {
                    self.active_session_by_agent
                        .insert(clean_ak.clone(), sid.clone());
                }
                self.active_center_tab = "session".to_string();
                self.session_subview = "interactive".to_string();
                self.active_worker_focus.clear();
                self.active_drill_task_id = None;
                self.board_selected_root_task_id = None;
                self.board_selected_node_id = None;
                self.board_project_filter.clear();
                self.selected_turn_id = None;
                self.editing_turn_id = None;
                self.editing_turn_draft.clear();
                self.more_menu_turn_id = None;
                if self.is_ceo_agent_key(&clean_ak) {
                    self.active_project_id = "global".to_string();
                    self.scene = PrimaryScene::CeoOriginHome;
                } else {
                    if let Some((proj_prefix, _)) = clean_ak.split_once(':') {
                        if proj_prefix != "global"
                            && (self.live_sync_enabled
                                || self.projects.iter().any(|p| p.id == proj_prefix))
                        {
                            self.active_project_id = proj_prefix.to_string();
                        }
                    }
                    self.scene = PrimaryScene::ProjectExplicitSession;
                }
                self.queued_prompt_items.clear();
                self.queued_prompts.clear();
                self.target_task_ref = None;
                self.pending_submission = None;
                self.sync_active_provider_model_from_scope();
                self.reveal_active_project_fold();
                live_sync::on_chat_session_selected(self, &clean_ak, &sid);
                self.ui_state_user_navigated = true;
                live_sync::on_ui_state_changed(self);
                let _decision = self.scroll_anchor.jump_to_bottom();
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_THREE_COL_BREAKPOINT_PX {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::CreateChatSession { agent_key, kind } => {
                let clean_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                live_sync::on_chat_session_created(self, &clean_ak, &kind);
            }
            UiV2Action::CancelNewSessionDialog => {
                self.new_session_dialog_open = false;
            }
            UiV2Action::ConfirmNewMainSession { agent_key } => {
                self.new_session_dialog_open = false;
                let target_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                if target_ak != self.active_agent_key {
                    let mut select_patches =
                        self.apply_action(UiV2Action::SelectSession { agent_key: target_ak.clone() })?;
                    patches.append(&mut select_patches);
                }
                self.close_transient_popovers();
                if self.live_sync_enabled {
                    // Backend `/new` creates a real fresh `sess-*` ID + journal and archives
                    // the previous active session; the chat_send ack carries the real
                    // sessionId and switches the active slot (do not optimistically reset to main).
                    live_sync::on_prompt_submitted(self, "/new", None, &[], "steer", None);
                } else {
                    self.remote_flags.status_notice =
                        Some("已请求新建会话；请在联网后确认新会话创建结果".to_string());
                }
                self.ui_state_user_navigated = true;
                live_sync::on_ui_state_changed(self);
            }
            UiV2Action::ArchiveChatSession {
                agent_key,
                session_id,
            } => {
                let clean_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                let sid = ha_types::normalize_session_id(Some(&session_id));
                let protected_main = self.is_ceo_agent_key(&clean_ak) && ha_types::is_main_session_id(&sid);
                if !protected_main {
                    let list = self.sessions_by_agent.entry(clean_ak.clone()).or_default();
                    let mut matched = false;
                    for s in list.iter_mut() {
                        if s.session_id == sid {
                            s.archived = true;
                            matched = true;
                        }
                    }
                    if !matched {
                        list.push(ChatSessionSummary {
                            session_id: sid.clone(),
                            title: "主会话".to_string(),
                            is_main: ha_types::is_main_session_id(&sid),
                            is_sub_session: !ha_types::is_main_session_id(&sid),
                            has_live_task: false,
                            accepts_external_ingress: false,
                            last_message_preview: String::new(),
                            updated_at: String::new(),
                            archived: true,
                        });
                    }
                    for h in &mut self.global_search_hits {
                        if h.agent_key == clean_ak && h.session_id == sid {
                            h.archived = true;
                        }
                    }
                    // Optimistically archive all tasks belonging to this session and their descendants.
                    let target_sid = ha_types::normalize_session_id(Some(&sid));
                    let mut to_archive: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    let mut bfs: std::collections::VecDeque<String> =
                        std::collections::VecDeque::new();
                    let mut children_map: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    for t in self.sse_store.tasks().values() {
                        if let Some(pid) = t.parent_task_id.as_deref() {
                            children_map
                                .entry(pid.to_string())
                                .or_default()
                                .push(t.task_id.clone());
                        }
                        if (t.agent_key.as_deref() == Some(clean_ak.as_str())
                            || t.current_owner.as_deref() == Some(clean_ak.as_str()))
                            && ha_types::normalize_session_id(t.session_id.as_deref()) == target_sid
                            && to_archive.insert(t.task_id.clone())
                        {
                            bfs.push_back(t.task_id.clone());
                        }
                    }
                    while let Some(tid) = bfs.pop_front() {
                        if let Some(kids) = children_map.get(&tid) {
                            for kid in kids {
                                if to_archive.insert(kid.clone()) {
                                    bfs.push_back(kid.clone());
                                }
                            }
                        }
                    }
                    for tid in &to_archive {
                        let _ = self.sse_store.set_task_archived_in_place(tid, true);
                        if let Some(detail) = self.task_details.get_mut(tid) {
                            detail.waiting_question = None;
                        }
                        self.approval_selection.remove(tid);
                        self.approval_audit_advice.remove(tid);
                        self.approval_multi_selected.remove(tid);
                    }
                    if !to_archive.is_empty() {
                        self.approval_items.retain(|it| !to_archive.contains(&it.id));
                    }
                    if self.active_agent_key == clean_ak && self.active_session_id == sid {
                        let next_sid = self
                            .sessions_by_agent
                            .get(&clean_ak)
                            .and_then(|list| {
                                list.iter()
                                    .find(|s| !s.archived && s.session_id != sid)
                                    .map(|s| s.session_id.clone())
                            })
                            .unwrap_or_else(|| ha_types::DEFAULT_MAIN_SESSION_ID.to_string());
                        self.active_session_id = next_sid.clone();
                        if !self.is_ceo_agent_key(&clean_ak) {
                            self.active_session_by_agent.insert(clean_ak.clone(), next_sid);
                        }
                    }
                }
                live_sync::on_chat_session_archived(self, &clean_ak, &sid);
            }
            UiV2Action::DeleteChatSession {
                agent_key,
                session_id,
            } => {
                let clean_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                let sid = ha_types::normalize_session_id(Some(&session_id));
                let protected_main = self.is_ceo_agent_key(&clean_ak) && ha_types::is_main_session_id(&sid);
                if !protected_main {
                    if let Some(list) = self.sessions_by_agent.get_mut(&clean_ak) {
                        list.retain(|s| s.session_id != sid);
                    }
                    self.global_search_hits
                        .retain(|h| !(h.agent_key == clean_ak && h.session_id == sid));
                    if self.active_agent_key == clean_ak && self.active_session_id == sid {
                        let next_sid = self
                            .sessions_by_agent
                            .get(&clean_ak)
                            .and_then(|list| {
                                list.iter()
                                    .find(|s| !s.archived)
                                    .map(|s| s.session_id.clone())
                            })
                            .unwrap_or_else(|| ha_types::DEFAULT_MAIN_SESSION_ID.to_string());
                        self.active_session_id = next_sid.clone();
                        if !self.is_ceo_agent_key(&clean_ak) {
                            self.active_session_by_agent.insert(clean_ak.clone(), next_sid);
                        }
                    }
                }
                live_sync::on_chat_session_deleted(self, &clean_ak, &sid);
            }
            UiV2Action::RestoreChatSession {
                agent_key,
                session_id,
            } => {
                let clean_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                let sid = ha_types::normalize_session_id(Some(&session_id));
                if let Some(list) = self.sessions_by_agent.get_mut(&clean_ak) {
                    for s in list.iter_mut() {
                        if s.session_id == sid {
                            s.archived = false;
                        }
                    }
                }
                for h in &mut self.global_search_hits {
                    if h.agent_key == clean_ak && h.session_id == sid {
                        h.archived = false;
                    }
                }
                self.remote_flags.status_notice = Some("已恢复会话".to_string());
                live_sync::on_chat_session_restored(self, &clean_ak, &sid);
            }
            UiV2Action::ReviveChatSession {
                agent_key,
                session_id,
                confirm_transfer,
            } => {
                let clean_ak = if agent_key.trim().is_empty() {
                    self.active_agent_key.clone()
                } else {
                    agent_key.trim().to_string()
                };
                let sid = ha_types::normalize_session_id(Some(&session_id));
                live_sync::on_chat_session_revived(self, &clean_ak, &sid, confirm_transfer);
            }
            UiV2Action::ConfirmIngressTransfer => {
                if let Some(pending) = self.pending_ingress_transfer.take() {
                    live_sync::on_confirm_ingress_transfer(self, &pending);
                }
            }
            UiV2Action::CancelIngressTransfer => {
                self.pending_ingress_transfer = None;
            }
            UiV2Action::SetSessionFilter { query } => {
                self.session_filter_query = query;
            }
            UiV2Action::OpenPanel { panel_tab } => {
                use crate::wire_tables::{
                    classify_open_panel_route, normalize_open_panel_tab_wire, OpenPanelRouteKind,
                };
                self.close_transient_popovers();
                let key = panel_tab.trim().to_ascii_lowercase();
                let norm = normalize_open_panel_tab_wire(&key)
                    .unwrap_or(key.as_str())
                    .to_string();
                match classify_open_panel_route(&norm) {
                    OpenPanelRouteKind::Session => {
                        if self.scene == PrimaryScene::ImplicitReadonlyDrill
                            || self.active_drill_task_id.is_some()
                        {
                            self.active_drill_task_id = None;
                            self.scene = if self.active_agent_key == self.ceo_agent_key {
                                PrimaryScene::CeoOriginHome
                            } else {
                                PrimaryScene::ProjectExplicitSession
                            };
                        }
                        self.active_center_tab = "session".to_string();
                        self.session_subview = "interactive".to_string();
                        self.active_worker_focus.clear();
                        self.collapse_live_folds();
                        self.drawer.close_overlays();
                    }
                    OpenPanelRouteKind::Approvals => {
                        self.drawer.open_drawer(DrawerKind::CeoPulseApprovals, false);
                        live_sync::on_panel_opened(self, "inbox");
                    }
                    OpenPanelRouteKind::DrawerPanel => {
                    if self.scene == PrimaryScene::ImplicitReadonlyDrill
                        || self.active_drill_task_id.is_some()
                    {
                        self.active_drill_task_id = None;
                        self.scene = if self.active_agent_key == self.ceo_agent_key {
                            PrimaryScene::CeoOriginHome
                        } else {
                            PrimaryScene::ProjectExplicitSession
                        };
                    }
                    self.drawer.active_panel_tab = norm.clone();
                    self.drawer.drawer_kind = DrawerKind::ProjectOrGlobalPanel;
                    self.active_center_tab = norm.clone();
                    self.drawer.close_overlays();
                    if norm == "stats" {
                        self.stats_loading = true;
                        if self.active_project_id.is_empty()
                            || self.scene == PrimaryScene::CeoOriginHome
                        {
                            self.stats_scope = "all".to_string();
                        }
                    }
                        live_sync::on_panel_opened(self, &norm);
                    }
                }
                self.ui_state_user_navigated = true;
                live_sync::on_ui_state_changed(self);
            }
            UiV2Action::SetStatsRange { range } => {
                let norm = crate::wire_tables::normalize_usage_stats_range_wire(&range);
                self.stats_range = norm.to_string();
                self.stats_loading = true;
                live_sync::queue_usage_stats_refresh(self);
            }
            UiV2Action::SetStatsScope { scope } => {
                let can_project = !self.active_project_id.is_empty()
                    && self.scene != PrimaryScene::CeoOriginHome;
                let norm = if scope.trim().eq_ignore_ascii_case("project") && can_project {
                    "project"
                } else {
                    "all"
                };
                self.stats_scope = norm.to_string();
                self.stats_loading = true;
                live_sync::queue_usage_stats_refresh(self);
            }
            UiV2Action::SetStatsBreakdownTab { tab } => {
                let norm = crate::wire_tables::normalize_stats_breakdown_tab_wire(&tab);
                self.stats_breakdown_tab = norm.to_string();
            }
            UiV2Action::RefreshStats => {
                self.stats_loading = true;
                live_sync::queue_usage_stats_refresh(self);
            }
            UiV2Action::SetSessionSubview { subview } => {
                use crate::wire_tables::{parse_session_subview_wire, SessionSubviewWire};
                self.close_transient_popovers();
                self.session_subview = match parse_session_subview_wire(&subview) {
                    SessionSubviewWire::Orchestrator => "orchestrator".to_string(),
                    SessionSubviewWire::Workers => "workers".to_string(),
                    SessionSubviewWire::Board => {
                        live_sync::queue_project_swarm_board(self);
                        "board".to_string()
                    }
                    SessionSubviewWire::Interactive => "interactive".to_string(),
                };
                self.active_worker_focus.clear();
            }
            UiV2Action::BoardUiControl { op, value } => {
                use crate::wire_tables::{parse_board_ui_control_op, BoardUiControlOp};
                self.close_transient_popovers();
                let clean_val = value.trim();
                match parse_board_ui_control_op(&op) {
                    Some(BoardUiControlOp::OpenRoot) if !clean_val.is_empty() => {
                        self.board_selected_root_task_id = Some(clean_val.to_string());
                        self.board_selected_node_id = None;
                        self.board_comm_filter = "all".to_string();
                        self.folds.close("board_only_selected_card");
                        self.folds.close("board_comm_focus_selected");
                        self.folds.close("board_comm_collapsed");
                        self.folds.close("board_comm_expanded");
                        self.active_center_tab = "board".to_string();
                        self.drawer.active_panel_tab = "board".to_string();
                        self.drawer.drawer_kind = DrawerKind::ProjectOrGlobalPanel;
                        live_sync::queue_swarm_board_for_root_task(self, clean_val);
                    }
                    Some(BoardUiControlOp::OpenRootEmbedded) if !clean_val.is_empty() => {
                        self.board_selected_root_task_id = Some(clean_val.to_string());
                        self.board_selected_node_id = None;
                        self.board_comm_filter = "all".to_string();
                        self.folds.close("board_only_selected_card");
                        self.folds.close("board_comm_focus_selected");
                        self.folds.close("board_comm_collapsed");
                        self.folds.close("board_comm_expanded");
                        live_sync::queue_swarm_board_for_root_task(self, clean_val);
                    }
                    Some(BoardUiControlOp::Back) => {
                        self.board_selected_root_task_id = None;
                        self.board_selected_node_id = None;
                        self.folds.close("board_only_selected_card");
                        self.folds.close("board_comm_focus_selected");
                        live_sync::queue_project_swarm_board(self);
                    }
                    Some(BoardUiControlOp::SelectNode) => {
                        if clean_val.is_empty()
                            || self.board_selected_node_id.as_deref() == Some(clean_val)
                        {
                            self.board_selected_node_id = None;
                            self.folds.close("board_only_selected_card");
                            self.folds.close("board_comm_focus_selected");
                        } else {
                            self.board_selected_node_id = Some(clean_val.to_string());
                        }
                    }
                    Some(BoardUiControlOp::JumpNode) if !clean_val.is_empty() => {
                        self.board_selected_node_id = Some(clean_val.to_string());
                        self.folds.close("board_only_selected_card");
                    }
                    Some(BoardUiControlOp::ClearNode) => {
                        self.board_selected_node_id = None;
                        self.folds.close("board_only_selected_card");
                        self.folds.close("board_comm_focus_selected");
                    }
                    Some(BoardUiControlOp::SetProject) => {
                        self.board_project_filter = if clean_val == "all" {
                            String::new()
                        } else {
                            clean_val.to_string()
                        };
                        self.board_selected_root_task_id = None;
                        self.board_selected_node_id = None;
                    }
                    Some(BoardUiControlOp::SetCommFilter) => {
                        self.board_comm_filter = if clean_val == "coord" {
                            "coord".to_string()
                        } else {
                            "all".to_string()
                        };
                    }
                    _ => {}
                }
            }
            UiV2Action::FocusWorker { task_id } => {
                self.close_transient_popovers();
                self.session_subview = "workers".to_string();
                self.active_worker_focus = task_id.trim().to_string();
            }
            UiV2Action::ToggleFreshness => {
                self.freshness_open = !self.freshness_open;
            }
            UiV2Action::SetDebugMode { on } => {
                self.debug_mode = on;
            }
            UiV2Action::SetBoardSubview { subview } => {
                let norm = crate::wire_tables::normalize_board_subview(&subview);
                self.board_subview = norm.to_string();
                if norm == "list" {
                    self.board_selected_root_task_id = None;
                }
            }
            UiV2Action::SelectDebugRequest { index } => {
                self.debug_context.selected_index = Some(index);
                live_sync::on_debug_request_selected(self, index);
            }
            UiV2Action::SelectContextLayer { order } => {
                self.selected_context_layer = order.filter(|n| *n > 0);
                self.selected_context_live_msg = None;
            }
            UiV2Action::SelectContextLiveMessage { index } => {
                self.selected_context_live_msg = index;
                self.selected_context_layer = None;
            }
            UiV2Action::RaiseSystemDanger { message } => {
                let clean = message.trim().to_string();
                if !clean.is_empty() {
                    self.system_danger_message = Some(clean);
                }
            }
            UiV2Action::DismissDanger => {
                self.auth_issue = None;
                self.system_danger_message = None;
                self.remote_flags.status_error_notice = None;
                self.remote_flags.status_notice = None;
            }
            UiV2Action::OpenThinkingModal { task_id } => {
                let clean_tid = task_id.trim().to_string();
                if !clean_tid.is_empty() {
                    self.thinking_modal_task_id = Some(clean_tid);
                }
            }
            UiV2Action::CloseThinkingModal => {
                self.thinking_modal_task_id = None;
            }
            UiV2Action::DrillTask { task_id } => {
                let clean_tid = task_id.trim().to_string();
                if clean_tid.is_empty() {
                    return Err("task_id 不能为空".to_string());
                }
                self.remote_flags.status_error_notice = None;
                self.remote_flags.status_notice = None;
                self.close_transient_popovers();
                self.active_center_tab = "session".to_string();
                self.session_subview = "interactive".to_string();
                self.active_worker_focus.clear();
                self.collapse_live_folds();
                self.active_drill_task_id = Some(clean_tid.clone());
                self.scene = PrimaryScene::ImplicitReadonlyDrill;
                self.sync_drill_task_scope(&clean_tid);
                live_sync::on_task_drilled(self, &clean_tid);
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_THREE_COL_BREAKPOINT_PX {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::ExitDrill => {
                self.remote_flags.status_error_notice = None;
                self.remote_flags.status_notice = None;
                self.close_transient_popovers();
                self.active_center_tab = "session".to_string();
                self.session_subview = "interactive".to_string();
                self.active_worker_focus.clear();
                self.collapse_live_folds();
                self.active_drill_task_id = None;
                if self.active_agent_key == self.ceo_agent_key {
                    self.scene = PrimaryScene::CeoOriginHome;
                } else {
                    self.scene = PrimaryScene::ProjectExplicitSession;
                }
            }
            UiV2Action::OpenPreview { kind, target } => {
                self.preview_target = target.clone();
                self.close_transient_popovers();
                if kind == DrawerKind::MarkdownPreview {
                    self.markdown_preview_title = target.clone();
                    self.markdown_preview_content = "正在从守护进程读取文档内容...".to_string();
                    live_sync::on_markdown_preview_opened(self, &target);
                }
                if kind == DrawerKind::MobileExec {
                    live_sync::on_mobile_exec_opened(self);
                }
                self.drawer.open_drawer(kind, false);
            }
            UiV2Action::CloseOverlays => {
                self.drawer.close_overlays();
                self.close_transient_popovers();
                self.selected_context_layer = None;
                self.selected_context_live_msg = None;
                self.thinking_modal_task_id = None;
            }
            UiV2Action::ToggleDrawerFullscreen => {
                self.drawer.drawer_fullscreen = !self.drawer.drawer_fullscreen;
            }
            UiV2Action::ToggleFold { fold_key } => {
                if let Some(pid) = fold_key.strip_prefix("space_proj:") {
                    let default_open = self.is_space_project_default_open(pid);
                    self.folds.toggle_or(&fold_key, default_open);
                } else if fold_key.starts_with("ceo_proj_tile:") {
                    let was_open = self.folds.is_open(&fold_key);
                    self.folds.close_with_prefix("ceo_proj_tile:");
                    if !was_open {
                        self.folds.open(&fold_key);
                    }
                } else if fold_key.starts_with("live_plan:") {
                    self.folds.toggle_or(&fold_key, true);
                } else if let Some(tid) = fold_key.strip_prefix("live_tile:") {
                    let was_open = self.folds.is_open(&fold_key)
                        || self.folds.is_open(&format!("live_stream:{tid}"));
                    if was_open {
                        self.folds.close(&fold_key);
                        self.folds.close(&format!("live_stream:{tid}"));
                    } else {
                        self.folds.open(&fold_key);
                    }
                } else if fold_key.starts_with("live_stream:") {
                    self.folds.toggle_or(&fold_key, false);
                } else if fold_key.starts_with("live_thinking:") {
                    self.folds.toggle_or(&fold_key, false);
                } else {
                    self.folds.toggle(&fold_key);
                }
                if !Self::is_transient_fold_key(&fold_key) {
                    self.ui_state_user_mutated_prefs = true;
                    live_sync::on_ui_state_changed(self);
                }
            }
            UiV2Action::ToggleTriageItem { domain, item_id } => {
                use crate::wire_tables::{parse_triage_domain_wire, TriageDomainWire};
                match parse_triage_domain_wire(&domain) {
                    Some(TriageDomainWire::Approvals) => {
                        self.approval_selection.toggle(&item_id);
                    }
                    Some(TriageDomainWire::Bugs) => {
                        self.bug_selection.toggle(&item_id);
                    }
                    Some(TriageDomainWire::Memory) => {
                        self.memory_selection.toggle(&item_id);
                    }
                    None => return Err(format!("未知批量勾选域 `{domain}`")),
                }
            }
            UiV2Action::SelectTop5Bugs => {
                let candidates: Vec<PrioritizedCandidate> = self
                    .bugs
                    .iter()
                    .map(|b| PrioritizedCandidate {
                        id: b.id.clone(),
                        priority_rank: severity_priority_rank(&b.severity),
                        eligible: !b.dispatched,
                    })
                    .collect();
                self.bug_selection.select_top_n(&candidates, 5);
            }
            UiV2Action::SubmitTriage { domain, approve, force } => {
                use crate::wire_tables::{parse_triage_domain_wire, TriageDomainWire};
                match parse_triage_domain_wire(&domain) {
                Some(TriageDomainWire::Approvals) => {
                    let allowed_ids: std::collections::BTreeSet<String> = self
                        .active_scene_approvals()
                        .into_iter()
                        .map(|it| it.id)
                        .collect();
                    let picked: Vec<String> = self
                        .approval_selection
                        .selected_ids()
                        .into_iter()
                        .filter(|id| allowed_ids.contains(id))
                        .collect();
                    live_sync::on_triage_submitted(self, "approvals", &picked, approve, force);
                    self.approval_items.retain(|it| !picked.contains(&it.id));
                    let next_st = if approve {
                        Some(TaskStatus::Running)
                    } else {
                        Some(TaskStatus::Failed)
                    };
                    for id in &picked {
                        self.approval_selection.remove(id);
                        self.approval_audit_advice.remove(id);
                        self.approval_multi_selected.remove(id);
                        let _cleared = self
                            .sse_store
                            .clear_task_pending_decision_in_place(id, next_st);
                    }
                    self.remote_flags.status_notice = Some(format!(
                        "已一次性{} {} 项审批",
                        if approve { "放行" } else { "驳回" },
                        picked.len()
                    ));
                }
                Some(TriageDomainWire::Bugs) => {
                    let picked = self.bug_selection.selected_ids();
                    if picked.is_empty() {
                        self.remote_flags.status_notice =
                            Some("请先勾选要派发的 Bug".to_string());
                    } else {
                        live_sync::on_triage_submitted(self, "bugs", &picked, approve, force);
                        self.bug_selection.clear();
                        self.remote_flags.status_notice = Some(if force {
                            format!("正在强制再派发 {} 项 Bug 给项目交互 Agent...", picked.len())
                        } else {
                            format!("正在向项目交互 Agent 派发 {} 项 Bug...", picked.len())
                        });
                    }
                }
                Some(TriageDomainWire::Memory) => {
                    let picked = self.memory_selection.selected_ids();
                    live_sync::on_triage_submitted(self, "memory", &picked, approve, force);
                    self.memory_candidates.retain(|m| !picked.contains(&m.id));
                    self.memory_selection.clear();
                    self.remote_flags.status_notice = Some(format!(
                        "已{} {} 项全局记忆晋升",
                        if approve { "批准" } else { "驳回" },
                        picked.len()
                    ));
                }
                None => return Err(format!("未知批量提交域 `{domain}`")),
                }
            }
            UiV2Action::SetSettingsLayer { layer } => {
                self.close_transient_popovers();
                self.drawer.open_settings(layer);
                live_sync::on_settings_opened(self);
            }
            UiV2Action::SetServerSettingsTab { tab } => {
                self.close_transient_popovers();
                self.drawer.settings_server_tab = tab.clone();
                if crate::provider_editor::resolve_settings_tab_surface(&tab)
                    == crate::provider_editor::SettingsTabSurface::CenterProviderWorkbench
                {
                    self.drawer.close_overlays();
                    self.active_center_tab = "providers".to_string();
                    self.provider_workbench.ensure_selected(
                        &self.provider_pool,
                        &self.default_provider_id,
                        &self.active_center_tab,
                    );
                } else {
                    self.drawer
                        .open_settings(SettingsLayer::RemoteServerAndProviders);
                }
                live_sync::on_settings_opened(self);
            }
            UiV2Action::PickEndpoint { raw_endpoint } => {
                self.conn.set_endpoint(&raw_endpoint)?;
                self.conn.last_probe_ok = Some(true);
                self.conn.last_probe_latency_ms = Some(12);
                self.auth_issue = None;
                live_sync::on_endpoint_switched(self);
            }
            UiV2Action::SelectHost { host_id } => {
                let Some(host) = self.hosts.iter().find(|h| h.host_id == host_id) else {
                    return Err(format!("未知主机节点 `{host_id}`"));
                };
                let target_ep = if host.is_self && self.bootstrap.platform == crate::ops::ClientPlatform::Android {
                    "http://127.0.0.1:10086".to_string()
                } else if !crate::micro_chips::endpoint_account::is_loopback_or_empty_host(&host.lan_host) {
                    format!("http://{}:10086", host.lan_host.trim())
                } else if !crate::micro_chips::endpoint_account::is_loopback_or_empty_host(&host.tailscale_host) {
                    format!("http://{}:10086", host.tailscale_host.trim())
                } else if host.is_self {
                    "http://127.0.0.1:10086".to_string()
                } else {
                    return Err(format!("节点 `{}` 暂无可用的局域网或 Tailscale IP", host.display_name));
                };
                let online = host.online;
                self.conn.connected_host_id = host_id;
                self.conn.set_endpoint(&target_ep)?;
                self.conn.last_probe_ok = Some(online);
                self.conn.last_probe_latency_ms = if online { Some(16) } else { None };
                live_sync::on_endpoint_switched(self);
            }
            UiV2Action::ToggleTokenVisibility => {
                self.conn.token_masked = !self.conn.token_masked;
            }
            UiV2Action::SaveAndProbeEndpoint {
                raw_url,
                bearer_token,
            } => {
                let trimmed_url = raw_url.trim();
                if trimmed_url.is_empty() || trimmed_url == "local" {
                    self.conn.active_url.clear();
                } else {
                    self.conn.set_endpoint(trimmed_url)?;
                }
                let clean_tok = bearer_token.trim();
                if !clean_tok.contains('•') {
                    self.conn.bearer_token = clean_tok.to_string();
                }
                if !self.live_sync_enabled && self.conn.bearer_token.trim().is_empty() {
                    self.conn.last_probe_ok = Some(false);
                    self.auth_issue = Some(RemoteAuthIssueKind::Http401Unauthorized);
                } else {
                    self.conn.last_probe_ok = Some(true);
                    self.conn.last_probe_latency_ms = Some(14);
                    self.auth_issue = None;
                    live_sync::on_endpoint_switched(self);
                }
            }
            UiV2Action::SwitchAccount => {
                self.conn.account_handle = if self.conn.account_handle == "fanzhang" {
                    "ops-studio".to_string()
                } else {
                    "fanzhang".to_string()
                };
            }
            UiV2Action::CycleProvider => {
                if !self.provider_pool.is_empty() {
                    let cur_idx = self
                        .provider_pool
                        .iter()
                        .position(|p| {
                            p.label == self.provider_model.active_provider
                                || p.id == self.provider_model.active_provider
                        })
                        .unwrap_or(0);
                    let next = &self.provider_pool[(cur_idx + 1) % self.provider_pool.len()];
                    let next_id = next.id.clone();
                    let next_model = next
                        .models
                        .first()
                        .cloned()
                        .unwrap_or_else(|| self.provider_model.active_model.clone());
                    let outcome = crate::provider_routing::apply_provider_route_mutation(
                        self,
                        crate::provider_routing::ProviderRouteMutation::SetModel {
                            target: crate::provider_routing::ProviderMutationTarget::ActiveSession,
                            provider_id: next_id,
                            model: next_model,
                        },
                    );
                    live_sync::sync_provider_persist_plan(self, outcome.persist);
                } else {
                    let next = crate::wire_tables::cycle_demo_provider_preset(
                        &self.provider_model.active_provider,
                    );
                    self.provider_model.active_provider = next.0.to_string();
                    self.provider_model.active_model = next.1.to_string();
                    self.provider_model.quota_summary = next.2.to_string();
                }
            }
            UiV2Action::CycleModel => {
                let pool_models = self
                    .provider_pool
                    .iter()
                    .find(|p| {
                        p.label == self.provider_model.active_provider
                            || p.id == self.provider_model.active_provider
                    })
                    .map(|p| (p.id.clone(), p.models.clone()));
                if let Some((pid, models)) = pool_models.filter(|(_, m)| !m.is_empty()) {
                    let idx = models
                        .iter()
                        .position(|m| *m == self.provider_model.active_model)
                        .unwrap_or(0);
                    let next_m = models[(idx + 1) % models.len()].clone();
                    let outcome = crate::provider_routing::apply_provider_route_mutation(
                        self,
                        crate::provider_routing::ProviderRouteMutation::SetModel {
                            target: crate::provider_routing::ProviderMutationTarget::ActiveSession,
                            provider_id: pid,
                            model: next_m,
                        },
                    );
                    live_sync::sync_provider_persist_plan(self, outcome.persist);
                } else {
                    self.provider_model.active_model =
                        crate::wire_tables::cycle_demo_model_preset(
                            &self.provider_model.active_model,
                        )
                        .to_string();
                }
            }
            UiV2Action::ToggleProjectOverride => {
                let scope = self.resolve_active_provider_scope();
                if matches!(
                    scope,
                    UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster
                ) {
                    if self.provider_model.project_override_enabled {
                        let outcome = crate::provider_routing::apply_provider_route_mutation(
                            self,
                            crate::provider_routing::ProviderRouteMutation::ClearModel {
                                target:
                                    crate::provider_routing::ProviderMutationTarget::ActiveSession,
                            },
                        );
                        if let Some(notice) = outcome.notice {
                            self.remote_flags.status_notice = Some(notice);
                        }
                        live_sync::sync_provider_persist_plan(self, outcome.persist);
                    } else {
                        self.remote_flags.status_notice = Some(
                            "直接点选上方 Provider 与模型即可覆盖并持久化到当前项目".to_string(),
                        );
                    }
                } else {
                    self.provider_model.project_override_enabled =
                        !self.provider_model.project_override_enabled;
                }
            }
            UiV2Action::ToggleTurbo => {
                self.provider_model.turbo_enabled = !self.provider_model.turbo_enabled;
                live_sync::on_turbo_toggled(self);
            }
            UiV2Action::ComposerInput { text } => {
                let trimmed = text.trim_start();
                let slash_open = trimmed.starts_with('/')
                    && !trimmed.chars().any(char::is_whitespace)
                    && !trimmed[1..].contains('/');
                self.slash_menu_open = slash_open;
                let trailing_tok = text
                    .rsplit_once(char::is_whitespace)
                    .map(|(_, tok)| tok)
                    .unwrap_or(text.as_str());
                let skill_open = trailing_tok.starts_with('$') && !trailing_tok[1..].contains('/');
                self.skill_menu_open = skill_open;
                if (skill_open || slash_open) && self.slash_skills.is_empty() {
                    live_sync::queue_skills_hydration(self);
                }
                self.composer_draft = text;
            }
            UiV2Action::ExecuteSlash { command } => {
                self.slash_menu_open = false;
                self.skill_menu_open = false;
                let trimmed = command.trim();
                if trimmed.starts_with('$') && trimmed.len() > 1 && !trimmed[1..].contains('/') {
                    let prefix = self
                        .composer_draft
                        .rfind(char::is_whitespace)
                        .map(|idx| &self.composer_draft[..=idx])
                        .unwrap_or("");
                    let next_draft = format!("{prefix}{trimmed} ");
                    self.composer_draft = next_draft.clone();
                    patches.push(DomPatch::SetInputValue {
                        selector: "#ha-composer-input".to_string(),
                        value: next_draft,
                    });
                    return Ok(patches);
                }
                self.composer_draft.clear();
                use crate::wire_tables::{parse_composer_slash_command, ComposerSlashCommand};
                match parse_composer_slash_command(trimmed) {
                    Some(ComposerSlashCommand::Compact) => {
                        if self.live_sync_enabled {
                            live_sync::on_prompt_submitted(self, "/compact", None, &[], "steer", None);
                            self.remote_flags.status_notice =
                                Some("已向后端发送 /compact 上下文压缩指令".to_string());
                        } else {
                            self.provider_model.context_used_tokens = 14_200;
                            self.remote_flags.status_notice =
                                Some("已执行 /compact：历史轮次已无损压缩进 L3 Checkpoint".to_string());
                        }
                    }
                    Some(ComposerSlashCommand::New) => {
                        self.new_session_dialog_open = true;
                        self.composer_plus_open = false;
                        self.composer_effort_open = false;
                        self.composer_mode_open = false;
                    }
                    Some(ComposerSlashCommand::Side) => {
                        self.remote_flags.status_notice = Some(
                            "交互会话保持唯一活跃会话（main），/side 旁路子会话已停用；请直接在当前主会话继续，或用 /new 重置主会话。"
                                .to_string(),
                        );
                    }
                    Some(ComposerSlashCommand::Clear) => {
                        self.queued_prompts.clear();
                        self.queued_prompt_items.clear();
                        self.selected_mcp_servers.clear();
                        self.target_task_ref = None;
                        self.pending_images.clear();
                        let slot_key = self.active_session_slot_key();
                        self.session_turns.insert(slot_key, Vec::new());
                        if self.is_ceo_agent_key(&self.active_agent_key)
                            && ha_types::is_main_session_id(&self.active_session_id)
                        {
                            self.ceo_turns.clear();
                        }
                        if self.live_sync_enabled {
                            live_sync::on_prompt_submitted(self, "/clear", None, &[], "steer", None);
                            self.remote_flags.status_notice =
                                Some("已清空当前会话上下文与输入区状态".to_string());
                        }
                    }
                    None => return Err(format!("未知 Slash 指令 `{trimmed}`")),
                }
                patches.push(DomPatch::SetInputValue {
                    selector: "#ha-composer-input".to_string(),
                    value: String::new(),
                });
            }
            UiV2Action::SetTargetTaskRef {
                mode,
                task_id,
                title,
            } => {
                let target_ak = self
                    .sse_store
                    .get_task(&task_id)
                    .and_then(|t| t.agent_key.clone())
                    .or_else(|| {
                        self.task_details
                            .get(&task_id)
                            .and_then(|d| d.agent_key.clone())
                    });
                if self.scene == PrimaryScene::ImplicitReadonlyDrill {
                    self.active_drill_task_id = None;
                    if let Some(ak) = target_ak {
                        self.active_agent_key = ak.clone();
                        if ak == self.ceo_agent_key {
                            self.scene = PrimaryScene::CeoOriginHome;
                        } else {
                            self.scene = PrimaryScene::ProjectExplicitSession;
                        }
                    } else if self.active_agent_key == self.ceo_agent_key {
                        self.scene = PrimaryScene::CeoOriginHome;
                    } else {
                        self.scene = PrimaryScene::ProjectExplicitSession;
                    }
                }
                self.target_task_ref = Some(TargetTaskRef {
                    mode,
                    task_id,
                    title,
                });
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_THREE_COL_BREAKPOINT_PX {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::ClearTargetTaskRef => {
                self.target_task_ref = None;
            }
            UiV2Action::AttachImage {
                media_type,
                data_base64,
            } => {
                if !data_base64.trim().is_empty() && self.pending_images.len() < 8 {
                    let mt = if media_type.trim().is_empty() {
                        "image/png".to_string()
                    } else {
                        media_type
                    };
                    self.pending_images.push((mt, data_base64));
                    self.remote_flags.status_notice = Some(format!(
                        "已附加 {} 张图片，随下一条指令直传守护进程",
                        self.pending_images.len()
                    ));
                }
            }
            UiV2Action::ClearImages => {
                self.pending_images.clear();
            }
            UiV2Action::SetTechMasterMode { enabled } => {
                self.composer_mode_open = false;
                let ak = self.active_agent_key.trim().to_string();
                if ak.ends_with(":tech_master") && !enabled {
                    let explicit_ak =
                        format!("{}:explicit", ak.trim_end_matches(":tech_master"));
                    if let Some(canon) = Self::canonical_interactive_mode_key(&explicit_ak) {
                        self.user_explicit_mode_agents.insert(canon);
                    }
                    let _ = self.set_interactive_mode_for_agent(&explicit_ak, false);
                    self.ui_state_user_mutated_prefs = true;
                    return self.apply_action(UiV2Action::SelectSession {
                        agent_key: explicit_ak,
                    });
                }
                if let Some(canon) = Self::canonical_interactive_mode_key(&ak) {
                    self.user_explicit_mode_agents.insert(canon);
                    let _ = self.set_interactive_mode_for_agent(&ak, enabled);
                    self.session_subview = "interactive".to_string();
                    self.ui_state_user_mutated_prefs = true;
                    live_sync::on_ui_state_changed(self);
                }
            }
            UiV2Action::ApplyBootUrlRoute {
                project_id,
                agent_key,
                session_id,
                panel_tab,
                drill_task_id,
            } => {
                let p = project_id.trim();
                let a = agent_key.trim();
                let s = session_id.trim();
                let tab = panel_tab.trim();
                let tid = drill_task_id.trim();
                if p.is_empty() && a.is_empty() && s.is_empty() && tab.is_empty() && tid.is_empty() {
                    return Ok(patches);
                }
                self.ui_state_url_pinned = true;
                self.close_transient_popovers();
                if !a.is_empty() {
                    self.active_agent_key = a.to_string();
                    if a.ends_with(":tech_master") {
                        let _ = self.set_interactive_mode_for_agent(a, true);
                    }
                    if a == self.ceo_agent_key || a.eq_ignore_ascii_case("global:ceo") {
                        self.active_project_id = "global".to_string();
                        self.scene = PrimaryScene::CeoOriginHome;
                    } else if let Some((proj_prefix, _)) = a.split_once(':') {
                        if proj_prefix != "global" {
                            self.active_project_id = proj_prefix.to_string();
                        }
                        self.scene = PrimaryScene::ProjectExplicitSession;
                    }
                } else if !p.is_empty() {
                    if p.eq_ignore_ascii_case("global") {
                        self.active_project_id = "global".to_string();
                        self.active_agent_key = self.ceo_agent_key.clone();
                        self.scene = PrimaryScene::CeoOriginHome;
                    } else {
                        self.active_project_id = p.to_string();
                        self.active_agent_key = format!("{p}:explicit");
                        self.scene = PrimaryScene::ProjectExplicitSession;
                    }
                }
                if !s.is_empty() {
                    let norm_sid = ha_types::normalize_session_id(Some(s));
                    self.active_session_id = norm_sid.clone();
                    if !self.is_ceo_agent_key(&self.active_agent_key) {
                        self.active_session_by_agent
                            .insert(self.active_agent_key.clone(), norm_sid);
                    }
                } else if !a.is_empty() || !p.is_empty() {
                    let ak_cur = self.active_agent_key.clone();
                    self.active_session_id = self.default_session_id_for_agent(&ak_cur);
                }
                if !tab.is_empty() && tab != "session" {
                    let norm_tab = tab.to_ascii_lowercase();
                    self.active_center_tab = norm_tab.clone();
                    if norm_tab == "approvals" {
                        self.drawer.open_drawer(DrawerKind::CeoPulseApprovals, false);
                        live_sync::on_panel_opened(self, "inbox");
                    } else {
                        self.drawer.active_panel_tab = norm_tab.clone();
                        self.drawer.drawer_kind = DrawerKind::ProjectOrGlobalPanel;
                        live_sync::on_panel_opened(self, &norm_tab);
                    }
                }
                if !tid.is_empty() {
                    self.active_drill_task_id = Some(tid.to_string());
                    self.scene = PrimaryScene::ImplicitReadonlyDrill;
                    live_sync::on_task_drilled(self, tid);
                }
                self.reveal_active_project_fold();
                self.sync_active_provider_model_from_scope();
                let ak_hyd = self.active_agent_key.clone();
                live_sync::queue_session_hydration(self, &ak_hyd);
            }
            UiV2Action::SubmitPrompt { text, mode, agent_mode } => {
                let clean = text.trim();
                if clean.is_empty() && self.pending_images.is_empty() {
                    return Ok(patches);
                }
                if clean.starts_with('/') && self.pending_images.is_empty() {
                    return self.apply_action(UiV2Action::ExecuteSlash {
                        command: clean.to_string(),
                    });
                }
                let effective_mode = crate::chips::composer_inject_chip::resolve_v2_submit_mode(
                    mode.as_deref(),
                    &self.busy_input_mode,
                );
                let tref = self.target_task_ref.take();
                let imgs = std::mem::take(&mut self.pending_images);
                let base_text = if clean.is_empty() {
                    "请查看所附截图并处理"
                } else {
                    clean
                };
                let prompt_body = if let Some(ref r) = tref {
                    format!("[{} -> {}] {base_text}", r.mode, r.title)
                } else {
                    base_text.to_string()
                };
                let tech_master_mode = (agent_mode.as_deref() == Some("tech_master")
                    || self.is_tech_master_mode_active())
                    && (self.active_agent_key == self.ceo_agent_key
                        || self.active_agent_key.eq_ignore_ascii_case("global:ceo")
                        || self.active_agent_key.ends_with(":explicit"));
                let active_ak = self.active_agent_key.clone();
                let active_sid = self.active_session_id.clone();
                self.mark_session_seen(&active_ak, &active_sid);
                live_sync::on_prompt_submitted(
                    self,
                    &prompt_body,
                    tref.as_ref(),
                    &imgs,
                    effective_mode,
                    tech_master_mode.then_some("tech_master"),
                );
                let ak = self.active_agent_key.clone();
                let slot_key = self.active_session_slot_key();
                let next_idx = self
                    .session_turns
                    .get(&slot_key)
                    .map(Vec::len)
                    .unwrap_or(if ha_types::is_main_session_id(&self.active_session_id) {
                        self.ceo_turns.len()
                    } else {
                        0
                    })
                    + 1;
                let display_prompt = if imgs.is_empty() {
                    prompt_body
                } else {
                    format!("[附图 {} 张] {prompt_body}", imgs.len())
                };
                if self.live_sync_enabled {
                    self.pending_submission = Some(PendingSubmissionEntry {
                        agent_key: ak.clone(),
                        session_id: ha_types::normalize_session_id(Some(&self.active_session_id)),
                        text: display_prompt.clone(),
                        started_at_hint: String::new(),
                    });
                }
                let new_turn = ConversationTurnEntry {
                    turn_id: format!("turn-user-{next_idx}"),
                    seq: None,
                    user_prompt: display_prompt,
                    timestamp_label: "刚刚".to_string(),
                    tool_traces: vec![ToolTraceItem {
                        tool_name: "session.send".to_string(),
                        target_summary: ak.clone(),
                        dot: DotSemantic::Normal,
                        status_text: if effective_mode == "queue" {
                            "已入队".to_string()
                        } else if self.live_sync_enabled {
                            "已发送".to_string()
                        } else {
                            "已派发".to_string()
                        },
                    }],
                    assistant_markdown: String::new(),
                    deliverables: Vec::new(),
                    pending_ask: None,
                    conclusion_outcome: None,
                    conclusion_title: String::new(),
                    conclusion_summary: String::new(),
                };
                self.session_turns
                    .entry(slot_key)
                    .or_default()
                    .push(new_turn.clone());
                if ha_types::is_main_session_id(&self.active_session_id) {
                    if self.scene == PrimaryScene::CeoOriginHome {
                        self.ceo_turns.push(new_turn);
                    } else if self.active_agent_key.ends_with(":explicit") {
                        self.project_turns
                            .entry(self.active_project_id.clone())
                            .or_default()
                            .push(new_turn);
                    }
                }
                self.composer_draft.clear();
                self.slash_menu_open = false;
                self.skill_menu_open = false;
                let _decision = self.scroll_anchor.jump_to_bottom();
                patches.push(DomPatch::SetInputValue {
                    selector: "#ha-composer-input".to_string(),
                    value: String::new(),
                });
            }
            UiV2Action::LoadOlderChat => {
                let ak = self.active_agent_key.clone();
                let slot_key = self.active_session_slot_key();
                let before_seq = self.chat_oldest_seq.get(&slot_key).copied().unwrap_or(0);
                if before_seq > 1 {
                    live_sync::on_load_older_chat(self, &ak, before_seq);
                }
            }
            UiV2Action::MergeSteerQueue => {
                if self.live_sync_enabled {
                    live_sync::on_merge_or_steer_queue(self);
                    self.queued_prompts.clear();
                    self.queued_prompt_items.clear();
                } else if !self.queued_prompts.is_empty() {
                    let merged = self.queued_prompts.join("；");
                    self.queued_prompts.clear();
                    self.queued_prompt_items.clear();
                    return self.apply_action(UiV2Action::SubmitPrompt {
                        text: format!("合并追加指示：{merged}"),
                        mode: Some("steer".to_string()),
                        agent_mode: None,
                    });
                }
            }
            UiV2Action::RerunTurn { turn_id } => {
                let found = self
                    .turns_for_active_session()
                    .iter()
                    .find(|t| t.turn_id == turn_id)
                    .map(|t| (t.seq, t.user_prompt.clone()));
                if let Some((seq_opt, prompt)) = found {
                    if self.live_sync_enabled {
                        if let Some(seq) = seq_opt {
                            live_sync::on_turn_rerun(self, seq, &prompt);
                            self.remote_flags.status_notice =
                                Some(format!("已从序号 #{seq} 回滚并重跑当前会话"));
                        } else {
                            self.composer_draft = prompt.clone();
                            patches.push(DomPatch::SetInputValue {
                                selector: "#ha-composer-input".to_string(),
                                value: prompt,
                            });
                        }
                    } else {
                        self.composer_draft = prompt.clone();
                        patches.push(DomPatch::SetInputValue {
                            selector: "#ha-composer-input".to_string(),
                            value: prompt,
                        });
                    }
                }
            }
            UiV2Action::MessageInteract {
                event,
                turn_id,
                text,
            } => {
                use crate::chips::borderless_stream_chip::{
                    resolve_v2_message_transition, V2MessageInteractionState,
                    V2MessageTransitionEvent,
                };
                let cur_state = if self.editing_turn_id.is_some() {
                    V2MessageInteractionState::Editing
                } else if self.selected_turn_id.is_some() || self.more_menu_turn_id.is_some() {
                    V2MessageInteractionState::Selected
                } else {
                    V2MessageInteractionState::Idle
                };
                let active_tid = self
                    .editing_turn_id
                    .as_deref()
                    .or(self.selected_turn_id.as_deref())
                    .or(self.more_menu_turn_id.as_deref());
                let same_turn = active_tid.is_some_and(|a| a == turn_id.trim());
                let ev = crate::wire_tables::parse_message_transition_event_wire(&event);
                if ev == V2MessageTransitionEvent::SubmitEdit {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let found = self
                            .turns_for_active_session()
                            .iter()
                            .find(|t| t.turn_id == turn_id)
                            .map(|t| t.seq);
                        if let Some(Some(seq)) = found {
                            let slot_key = self.active_session_slot_key();
                            if let Some(turns) = self.session_turns.get_mut(&slot_key) {
                                if let Some(idx) = turns.iter().position(|t| t.turn_id == turn_id) {
                                    turns[idx].user_prompt = trimmed.to_string();
                                    turns[idx].assistant_markdown.clear();
                                    turns[idx].deliverables.clear();
                                    turns[idx].pending_ask = None;
                                    turns.truncate(idx + 1);
                                }
                            }
                            if ha_types::is_main_session_id(&self.active_session_id) {
                                let main_turns = if self.is_ceo_agent_key(&self.active_agent_key) {
                                    Some(&mut self.ceo_turns)
                                } else {
                                    self.project_turns.get_mut(&self.active_project_id)
                                };
                                if let Some(turns) = main_turns {
                                    if let Some(idx) = turns.iter().position(|t| t.turn_id == turn_id) {
                                        turns[idx].user_prompt = trimmed.to_string();
                                        turns[idx].assistant_markdown.clear();
                                        turns[idx].deliverables.clear();
                                        turns[idx].pending_ask = None;
                                        turns.truncate(idx + 1);
                                    }
                                }
                            }
                            if self.live_sync_enabled {
                                live_sync::on_turn_rerun(self, seq, trimmed);
                            }
                            self.remote_flags.status_notice =
                                Some(format!("已修改并从序号 #{seq} 重跑"));
                        }
                    }
                }
                let (next_state, open_more, toggle_more) =
                    resolve_v2_message_transition(cur_state, ev, same_turn);
                match next_state {
                    V2MessageInteractionState::Idle => {
                        self.selected_turn_id = None;
                        self.editing_turn_id = None;
                        self.editing_turn_draft.clear();
                        self.more_menu_turn_id = None;
                    }
                    V2MessageInteractionState::Editing => {
                        let draft = self
                            .turns_for_active_session()
                            .iter()
                            .find(|t| t.turn_id == turn_id)
                            .map(|t| t.user_prompt.clone())
                            .unwrap_or_default();
                        self.selected_turn_id = None;
                        self.editing_turn_id = Some(turn_id);
                        self.editing_turn_draft = draft;
                        self.more_menu_turn_id = None;
                    }
                    V2MessageInteractionState::Selected => {
                        let next_more = if toggle_more {
                            if self.more_menu_turn_id.as_deref() == Some(turn_id.as_str()) {
                                None
                            } else {
                                Some(turn_id.clone())
                            }
                        } else if open_more {
                            Some(turn_id.clone())
                        } else {
                            None
                        };
                        self.selected_turn_id = Some(turn_id);
                        self.editing_turn_id = None;
                        self.editing_turn_draft.clear();
                        self.more_menu_turn_id = next_more;
                    }
                }
            }
            UiV2Action::ResolveAskUser {
                turn_id,
                chosen_option,
            } => {
                let task_id = turn_id.strip_prefix("task-").unwrap_or(&turn_id).to_string();
                live_sync::on_ask_user_resolved(self, &turn_id, &chosen_option);
                for turns in std::iter::once(&mut self.ceo_turns)
                    .chain(self.project_turns.values_mut())
                    .chain(self.session_turns.values_mut())
                {
                    for turn in turns {
                        if turn.turn_id == turn_id {
                            if let Some(ask) = &mut turn.pending_ask {
                                ask.resolved_choice = Some(chosen_option.clone());
                            }
                        }
                    }
                }
                self.approval_items.retain(|it| it.id != task_id);
                self.approval_selection.remove(&task_id);
                self.approval_audit_advice.remove(&task_id);
                self.approval_multi_selected.remove(&task_id);
                let _cleared = self
                    .sse_store
                    .clear_task_pending_decision_in_place(&task_id, Some(TaskStatus::Running));
                if let Some(detail) = self.task_details.get_mut(&task_id) {
                    detail.waiting_question = None;
                }
            }
            UiV2Action::TaskOp { task_id, op } => {
                use crate::wire_tables::{parse_ui_task_op_wire, UiTaskOpLocalEffect};
                let Some(spec) = parse_ui_task_op_wire(&op) else {
                    return Err(format!("未知任务动作 `{op}`"));
                };
                let next_status = spec.next_status;
                live_sync::on_task_op_dispatched(self, &task_id, &op);
                match spec.local_effect {
                    UiTaskOpLocalEffect::SetArchived(true) => {
                        let _archived = self.sse_store.set_task_archived_in_place(&task_id, true);
                        if let Some(detail) = self.task_details.get_mut(&task_id) {
                            detail.waiting_question = None;
                        }
                        self.approval_items.retain(|it| it.id != task_id);
                        self.approval_selection.remove(&task_id);
                        self.approval_audit_advice.remove(&task_id);
                        self.approval_multi_selected.remove(&task_id);
                    }
                    UiTaskOpLocalEffect::SetArchived(false) => {
                        let _archived = self.sse_store.set_task_archived_in_place(&task_id, false);
                    }
                    UiTaskOpLocalEffect::ClearApproval => {
                        self.approval_items.retain(|it| it.id != task_id);
                        self.approval_selection.remove(&task_id);
                        self.approval_audit_advice.remove(&task_id);
                        self.approval_multi_selected.remove(&task_id);
                        let _cleared = self
                            .sse_store
                            .clear_task_pending_decision_in_place(&task_id, next_status);
                    }
                    UiTaskOpLocalEffect::StatusOnly => {
                        if let Some(st) = next_status {
                            let _updated = self.sse_store.set_task_status_in_place(&task_id, st);
                        }
                    }
                }
            }
            UiV2Action::CreateWorkspace { name, cwd } => {
                let clean_cwd = cwd.trim();
                if clean_cwd.is_empty() {
                    return Err("工作区目录路径 cwd 不能为空".to_string());
                }
                let clean_name = if name.trim().is_empty() {
                    clean_cwd
                        .rsplit('/')
                        .find(|s| !s.is_empty())
                        .unwrap_or("Workspace")
                } else {
                    name.trim()
                };
                live_sync::on_workspace_created(self, clean_name, clean_cwd);
                self.remote_flags.status_notice =
                    Some(format!("正在注册工作区 `{clean_name}` ({clean_cwd})..."));
            }
            UiV2Action::BrowseWorkspaceDir { path } => {
                self.ws_dir_browser.loading = true;
                self.ws_dir_browser.error = None;
                self.ws_dir_browser.filter_query.clear();
                live_sync::on_workspace_dir_browsed(self, path.trim());
            }
            UiV2Action::FilterWorkspaceDirs { query } => {
                self.ws_dir_browser.filter_query = query;
            }
            UiV2Action::UpdateWorkspace { ws_id, name, cwd } => {
                let id = ws_id.trim();
                if id.is_empty() {
                    return Err("工作区 ID 不能为空".to_string());
                }
                let clean_name = name.trim();
                let clean_cwd = cwd.trim();
                if clean_name.is_empty() && clean_cwd.is_empty() {
                    return Err("工作区名称和目录不能都为空".to_string());
                }
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == id) {
                    if !clean_name.is_empty() {
                        ws.name = clean_name.to_string();
                    }
                    if !clean_cwd.is_empty() {
                        ws.cwd = clean_cwd.to_string();
                    }
                }
                live_sync::on_workspace_updated(self, id, clean_name, clean_cwd);
                self.remote_flags.status_notice =
                    Some(format!("已更新工作区 `{id}`"));
            }
            UiV2Action::UpdateProject {
                project_id,
                name,
                cwd,
                max_concurrency,
            } => {
                let id = project_id.trim();
                if id.is_empty() {
                    return Err("项目 ID 不能为空".to_string());
                }
                let clean_name = name.trim();
                let clean_cwd = cwd.trim();
                if clean_name.is_empty() && clean_cwd.is_empty() && max_concurrency.is_none() {
                    return Err("项目名称、目录和在线并发上限不能都为空".to_string());
                }
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == id) {
                    if !clean_name.is_empty() {
                        project.name = clean_name.to_string();
                        project.raw_name = clean_name.to_string();
                    }
                    if !clean_cwd.is_empty() {
                        project.cwd = clean_cwd.to_string();
                    }
                    if let Some(max_c) = max_concurrency {
                        let clamped = max_c.clamp(1, 32);
                        project.max_concurrency = clamped;
                        project.high_concurrency = clamped >= 3;
                    }
                }
                live_sync::on_project_updated(self, id, clean_name, clean_cwd, max_concurrency);
                self.remote_flags.status_notice = Some(match max_concurrency {
                    Some(max_c) => format!(
                        "已更新项目 `{id}`（总在线并发上限 {} · 仅限制新启动，不强杀已有在线任务）",
                        max_c.clamp(1, 32)
                    ),
                    None => format!("已更新项目 `{id}`"),
                });
            }
            UiV2Action::AddAllowedPath { path } => {
                let clean = path.trim();
                if !clean.is_empty() {
                    if !self.allowed_paths.iter().any(|p| p == clean) {
                        self.allowed_paths.push(clean.to_string());
                    }
                    live_sync::on_allowed_path_added(self, clean);
                    self.remote_flags.status_notice =
                        Some(format!("已添加免审批目录 `{clean}`"));
                }
            }
            UiV2Action::BackendOp {
                resource,
                target_id,
                op,
                arg1,
                arg2,
                arg3,
            } => {
                live_sync::on_generic_backend_op(
                    self,
                    &resource,
                    &target_id,
                    &op,
                    &arg1,
                    &arg2,
                    &arg3,
                );
            }
            UiV2Action::RefreshLiveState => {
                self.sse_store.reset_for_reconnect();
                self.chat_latest_seq.clear();
                self.task_journal_latest_seq.clear();
                self.agent_state_hydrated_version.clear();
                self.authoritative_projection_version = 0;
                live_sync::queue_full_hydration(self);
            }
            UiV2Action::ToggleGlobalPause => {
                self.remote_flags.global_paused = !self.remote_flags.global_paused;
                live_sync::on_global_pause_toggled(self);
            }
            UiV2Action::ToggleRemoteFlag { flag } => {
                use crate::wire_tables::{parse_remote_flag_toggle_wire, RemoteFlagToggleWire};
                match parse_remote_flag_toggle_wire(&flag) {
                    Some(RemoteFlagToggleWire::QqGateway) => {
                        self.remote_flags.qq_gateway_on = !self.remote_flags.qq_gateway_on;
                    }
                    Some(RemoteFlagToggleWire::SandboxFence) => {
                        self.remote_flags.sandbox_fence_on = !self.remote_flags.sandbox_fence_on;
                    }
                    Some(RemoteFlagToggleWire::LowPower) => {
                        self.remote_flags.low_power_mode = !self.remote_flags.low_power_mode;
                    }
                    Some(RemoteFlagToggleWire::ApplyOta) => {
                        if self.live_sync_enabled {
                            self.remote_flags.status_notice =
                                Some("正在向守护进程提交热更新重启请求...".to_string());
                        } else if let Some(staged) = self.remote_flags.ota_staged_version.take() {
                            self.remote_flags.lkg_backup_version =
                                self.remote_flags.active_daemon_version.clone();
                            self.remote_flags.active_daemon_version = staged;
                            self.remote_flags.status_notice =
                                Some("已预约空闲窗口无暴力热切换至新版本".to_string());
                        }
                    }
                    None => return Err(format!("未知远端开关 `{flag}`")),
                }
                live_sync::on_remote_flag_toggled(self, &flag);
            }
            UiV2Action::ToggleVoice => {
                self.voice_listening = !self.voice_listening;
            }
            UiV2Action::UserScroll {
                scroll_top,
                client_height,
                scroll_height,
            } => {
                let decision = self.scroll_anchor.on_user_scroll(ScrollViewportMetrics {
                    scroll_top,
                    client_height,
                    scroll_height,
                });
                let show_pill = matches!(
                    decision,
                    ScrollAnchorDecision::HoldReadingLock {
                        show_jump_pill: true
                    }
                );
                patches.push(DomPatch::ToggleClass {
                    selector: "#ha-scroll-jump-pill".to_string(),
                    class_name: "is-visible".to_string(),
                    enabled: show_pill,
                });
            }
            UiV2Action::JumpToBottom => {
                let _decision = self.scroll_anchor.jump_to_bottom();
                patches.push(DomPatch::ToggleClass {
                    selector: "#ha-scroll-jump-pill".to_string(),
                    class_name: "is-visible".to_string(),
                    enabled: false,
                });
            }
            UiV2Action::IngestHttpResponse {
                tag,
                status_code,
                content_type,
                body,
            } => {
                live_sync::ingest_http_response(self, &tag, status_code, &content_type, &body);
            }
            UiV2Action::IngestSseEvent {
                event_name,
                seq,
                data_json,
            } => {
                live_sync::ingest_sse_event(self, &event_name, seq, &data_json);
            }
            UiV2Action::NoteLiveConnection { ok } => {
                self.conn.last_probe_ok = Some(ok);
                if ok {
                    self.auth_issue = None;
                }
            }
            UiV2Action::OpenGlobalSearch { scope, project_id } => {
                self.close_transient_popovers();
                self.global_search_open = true;
                if let Some(s) = scope {
                    let norm = match s.trim().to_ascii_lowercase().as_str() {
                        "current" => "current",
                        _ => "all",
                    };
                    self.global_search_scope = norm.to_string();
                }
                if self.global_search_scope == "current" {
                    self.global_search_project_id = project_id
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            (!self.active_project_id.trim().is_empty())
                                .then(|| self.active_project_id.clone())
                        });
                } else {
                    self.global_search_project_id = None;
                }
                live_sync::queue_session_search(self);
            }
            UiV2Action::CloseGlobalSearch => {
                self.global_search_open = false;
                self.global_search_loading = false;
            }
            UiV2Action::SetGlobalSearchQuery { query } => {
                self.global_search_query = query;
                live_sync::queue_session_search(self);
            }
            UiV2Action::SetGlobalSearchScope { scope } => {
                self.global_search_scope = match scope.trim().to_ascii_lowercase().as_str() {
                    "current" => "current".to_string(),
                    _ => "all".to_string(),
                };
                if self.global_search_scope == "all" {
                    self.global_search_project_id = None;
                } else if self
                    .global_search_project_id
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                {
                    self.global_search_project_id = (!self.active_project_id.trim().is_empty())
                        .then(|| self.active_project_id.clone());
                }
                live_sync::queue_session_search(self);
            }
            UiV2Action::SetGlobalSearchKind { kind } => {
                self.global_search_kind =
                    crate::wire_tables::normalize_global_search_kind_wire(&kind).to_string();
                live_sync::queue_session_search(self);
            }
            UiV2Action::ToggleGlobalSearchBody => {
                self.global_search_include_body = !self.global_search_include_body;
                live_sync::queue_session_search(self);
            }
            UiV2Action::ToggleProjectHistoryExpand { project_id } => {
                let pid = project_id.trim();
                if !pid.is_empty() {
                    if !self.expanded_history_projects.remove(pid) {
                        self.expanded_history_projects.insert(pid.to_string());
                        live_sync::queue_archived_sessions_for_project(self, pid);
                    }
                    self.ui_state_user_mutated_prefs = true;
                    live_sync::on_ui_state_changed(self);
                }
            }
            UiV2Action::SelectSearchHit {
                agent_key,
                session_id,
                project_id,
            } => {
                self.global_search_open = false;
                self.global_search_loading = false;
                self.close_transient_popovers();
                let norm_sid = ha_types::normalize_session_id(Some(&session_id));
                if let Some(pid) = project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "global")
                {
                    self.active_project_id = pid.to_string();
                    self.folds.open(format!("space_proj:{pid}"));
                }
                self.search_highlight_session_id = Some(norm_sid.clone());
                let res = self.apply_action(UiV2Action::SelectChatSession {
                    agent_key,
                    session_id: norm_sid,
                });
                return res;
            }
            UiV2Action::ToggleScopeMenu => {
                let next = !self.scope_menu_open;
                self.close_transient_popovers();
                self.scope_menu_open = next;
            }
            UiV2Action::ToggleComposerPlus => {
                let next = !self.composer_plus_open;
                self.close_transient_popovers();
                self.composer_plus_open = next;
            }
            UiV2Action::ToggleComposerEffort => {
                let next = !self.composer_effort_open;
                self.close_transient_popovers();
                self.composer_effort_open = next;
            }
            UiV2Action::ToggleComposerMode => {
                let next = !self.composer_mode_open;
                self.close_transient_popovers();
                self.composer_mode_open = next;
            }
            UiV2Action::CloseTransientPopovers => {
                self.close_transient_popovers();
            }
            UiV2Action::RetryChatHistory => {
                let slot_key = self.active_session_slot_key();
                self.chat_error_slots.remove(&slot_key);
                self.chat_loading_slots.insert(slot_key);
                let ak = self.active_agent_key.clone();
                live_sync::queue_session_hydration(self, &ak);
            }
            UiV2Action::SetMobileExecTab { tab } => {
                self.mobile_exec.active_tab =
                    crate::wire_tables::normalize_mobile_exec_tab_wire(&tab).to_string();
            }
        }
        Ok(patches)
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg(test)]
fn build_seed_snapshot(
    task_id: &str,
    title: &str,
    role: SubagentRole,
    status: TaskStatus,
    turn_count: u64,
    with_receipt: bool,
) -> TaskSnapshot {
    let review_receipts = if with_receipt {
        vec![ReviewReceipt {
            receipt_id: format!("rcpt-{task_id}"),
            review_ticket_id: Some("TKT-204".to_string()),
            reviewer_task_id: task_id.to_string(),
            reviewed_task_id: Some("task-worker-chips".to_string()),
            reviewed_delivery_version: Some(1),
            reviewer_agent_key: "humanagent:sub:reviewer".to_string(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "pass".to_string(),
            summary: "20/20 算子与小芯片单测全绿，0 蓝色微点".to_string(),
            report_path: None,
            issued_at: "2026-12-19T07:00:00Z".to_string(),
        }]
    } else {
        Vec::new()
    };
    TaskSnapshot {
        task_id: task_id.to_string(),
        title: title.to_string(),
        directive: title.to_string(),
        goal_patches: Vec::new(),
        active_goal_patch_seq: 0,
        project_id: Some("humanagent".to_string()),
        parent_task_id: None,
        ticket_id: Some("TKT-204".to_string()),
        bug_ids: Vec::new(),
        canonical_dispatch_kind: None,
        delivery_outcome: None,
        delivery_version: 1,
        requires_manager_acceptance: false,
        accounted_delivery_sources: Vec::new(),
        consumed_delivery_ids: Vec::new(),
        creator_id: Some("global:ceo".to_string()),
        manager_id: None,
        origin_task_id: None,
        leader_agent_key: None,
        current_owner: None,
        proxy_agent: None,
        owner_epoch: 1,
        stage: None,
        resume_checkpoint_id: None,
        participants: Vec::new(),
        progress_note: None,
        closed_by: None,
        closed_at: None,
        requires_creator_close: false,
        subagent_role: Some(role),
        task_kind: None,
        task_category: TaskCategory::Standard,
        dispatch_purpose: None,
        provider_id: None,
        model_override: None,
        provider_override_pinned: false,
        depends_on: Vec::new(),
        dependency_requirements: BTreeMap::new(),
        parent_wake_policy: None,
        accepted_delivery_event_id: None,
        accepted_delivery_version: None,
        manager_rejection_reason: None,
        write_scope: Vec::new(),
        images: Vec::new(),
        agent_key: Some("humanagent:explicit".to_string()),
        session_id: None,
        workspace_cwd: None,
        status,
        output: String::new(),
        turn_count,
        retry_count: 0,
        created_at: "2026-12-19T06:30:00Z".to_string(),
        updated_at: "2026-12-19T07:00:00Z".to_string(),
        checkpoint: None,
        checkpoints: Vec::new(),
        active_checkpoint_id: None,
        branch_epoch: 0,
        parent_branch_epoch: None,
        memory_scanned_at: None,
        memory_audit_source_task_ids: Vec::new(),
        error: None,
        waiting_question: None,
        executor_notice: None,
        pending_ask: None,
        pending_approval: None,
        archived: false,
        plan_steps: Vec::new(),
        review_receipts,
        approved_extra_paths: Vec::new(),
        enabled_mcp_servers: Vec::new(),
        last_input_is_human_origin: false,
        last_board_seq: None,
        wake_on_board: None,
        interactive_mode: None,
        changed_files: Vec::new(),
        latest_verification: None,
        prose_updates: Vec::new(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg(test)]
fn seed_default_tasks() -> Vec<(u64, TaskSnapshot)> {
    vec![
        (
            1,
            build_seed_snapshot(
                "task-worker-chips",
                "拼装 C1~C7 业务大芯片与 WASM 增量挂载",
                SubagentRole::Worker,
                TaskStatus::Running,
                6,
                false,
            ),
        ),
        (
            2,
            build_seed_snapshot(
                "task-reviewer-gate",
                "独立门禁校验：0 蓝色微点 & Clippy -D warnings",
                SubagentRole::Reviewer,
                TaskStatus::ReadyForReview,
                3,
                true,
            ),
        ),
        (
            3,
            build_seed_snapshot(
                "task-auditor-patrol",
                "隐式巡检：跨端离线 WASM 首屏协议一致性审计",
                SubagentRole::Auditor,
                TaskStatus::Succeeded,
                4,
                true,
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_reduces_project_switch_session_switch_top5_bugs_batch_approval_and_slash_compact() {
        let mut store = UiV2AppStore::demo(392);
        assert_eq!(store.scene, PrimaryScene::CeoOriginHome);
        assert_eq!(store.ceo_pulse_dot(), DotSemantic::Abnormal);
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        assert_eq!(store.scene, PrimaryScene::ProjectExplicitSession);
        assert_eq!(store.active_agent_key, "humanagent:explicit");
        assert!(store.folds.is_open("space_proj:humanagent"));
        assert_eq!(
            store.project_display_name(Some("humanagent"), None),
            "HumanAgent"
        );
        assert_eq!(
            store.project_display_name(Some("proj-deadbeef"), None),
            "当前项目"
        );
        assert_eq!(store.session_display_label("global:ceo"), "CEO 全局总控");
        assert_eq!(
            store.session_display_label("humanagent:explicit"),
            "HumanAgent · 交互"
        );
        let sample_task = build_seed_snapshot(
            "t-proj",
            "test",
            SubagentRole::Worker,
            TaskStatus::Running,
            1,
            false,
        );
        assert!(store.task_belongs_to_project(&sample_task, "humanagent"));
        assert!(!store.task_belongs_to_project(&sample_task, "zterm"));
        assert!(store.is_space_project_default_open("humanagent"));
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "space_proj:humanagent".into(),
            })
            .unwrap();
        assert!(!store
            .folds
            .is_open_or("space_proj:humanagent", store.is_space_project_default_open("humanagent")));
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "space_proj:humanagent".into(),
            })
            .unwrap();
        assert!(store
            .folds
            .is_open_or("space_proj:humanagent", store.is_space_project_default_open("humanagent")));
        store
            .apply_action(UiV2Action::SelectSession {
                agent_key: "humanagent:auditor".into(),
            })
            .unwrap();
        assert_eq!(store.active_agent_key, "humanagent:auditor");
        assert_eq!(store.active_project_id, "humanagent");

        store.apply_action(UiV2Action::SelectTop5Bugs).unwrap();
        assert_eq!(store.bug_selection.len(), 3);
        store
            .apply_action(UiV2Action::SubmitTriage {
                domain: "bugs".into(),
                approve: true,
                force: false,
            })
            .unwrap();
        assert_eq!(store.bug_selection.len(), 0);
        assert!(store.bugs.iter().all(|b| !b.dispatched));
        assert!(store
            .remote_flags
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("正在向项目交互 Agent 派发")));

        store
            .apply_action(UiV2Action::SubmitTriage {
                domain: "approvals".into(),
                approve: true,
                force: false,
            })
            .unwrap();
        assert!(store.approval_items.is_empty());
        assert_eq!(store.ceo_pulse_dot(), DotSemantic::Abnormal);

        store
            .apply_action(UiV2Action::TaskOp {
                task_id: "task-reviewer-gate".into(),
                op: "accept_close".into(),
            })
            .unwrap();
        assert_eq!(store.ceo_pulse_dot(), DotSemantic::Normal);

        store
            .apply_action(UiV2Action::SubmitPrompt {
                text: "/compact".into(),
                mode: None,
                agent_mode: None,
            })
            .unwrap();
        assert_eq!(store.provider_model.context_used_tokens, 14_200);
    }

    #[test]
    fn slash_command_hydrates_skills_filters_and_prefills_composer() {
        let mut store = UiV2AppStore::demo(1280);
        let body = r#"{"ok":true,"skills":[
            {"name":"grill-me","scope":"humanagent","description":"逐轮追问","disableModelInvocation":false,"userInvocable":true},
            {"name":"proj-check","scope":"workspace","description":"项目自检","disableModelInvocation":true,"userInvocable":true},
            {"name":"hidden-bg","scope":"global","description":"隐藏技能","disableModelInvocation":true,"userInvocable":false}
        ]}"#;
        live_sync::ingest_http_response(&mut store, "skills", 200, "application/json", body);
        assert_eq!(store.slash_skills.len(), 2);

        store
            .apply_action(UiV2Action::ComposerInput {
                text: "/".into(),
            })
            .unwrap();
        assert!(store.slash_menu_open && !store.skill_menu_open);
        let slash_html = crate::chips::composer_inject_chip::render_composer_dock_chip(&store).unwrap();
        assert!(slash_html.contains("/compact"), "slash popup must list built-in /compact");
        assert!(!slash_html.contains("grill-me"), "slash popup must not mix skills");

        store
            .apply_action(UiV2Action::ComposerInput {
                text: "帮我用 $grill".into(),
            })
            .unwrap();
        assert!(!store.slash_menu_open && store.skill_menu_open);
        let html = crate::chips::composer_inject_chip::render_composer_dock_chip(&store).unwrap();
        assert!(html.contains("$grill-me"), "dollar popup must list $grill-me");
        assert!(!html.contains("$proj-check"), "query $grill must filter out $proj-check");
        assert!(!html.contains("$hidden-bg"), "non-invocable skill must be hidden");

        let patches = store
            .apply_action(UiV2Action::ExecuteSlash {
                command: "$grill-me".into(),
            })
            .unwrap();
        assert_eq!(store.composer_draft, "帮我用 $grill-me ");
        assert!(!store.skill_menu_open);
        assert!(patches.iter().any(|p| matches!(
            p,
            DomPatch::SetInputValue { selector, value }
            if selector == "#ha-composer-input" && value == "帮我用 $grill-me "
        )));
    }
    #[test]
    fn switching_session_or_drill_resets_live_turn_folds_closed() {
        let mut store = UiV2AppStore::new(1360);
        for key in ["live_stream:task-1", "live_turn_steps:task-1"] {
            store
                .apply_action(UiV2Action::ToggleFold { fold_key: key.into() })
                .unwrap();
            assert!(store.folds.is_open(key));
        }
        store
            .apply_action(UiV2Action::DrillTask { task_id: "task-1".into() })
            .unwrap();
        assert!(!store.folds.is_open("live_stream:task-1"));
        assert!(!store.folds.is_open("live_turn_steps:task-1"));

        store
            .apply_action(UiV2Action::ToggleFold { fold_key: "live_turn_steps:task-1".into() })
            .unwrap();
        assert!(store.folds.is_open("live_turn_steps:task-1"));
        store
            .apply_action(UiV2Action::SelectSession { agent_key: "humanagent:explicit".into() })
            .unwrap();
        assert!(!store.folds.is_open("live_turn_steps:task-1"));
        assert!(!store.folds.is_open("live_stream:task-1"));
    }

}
