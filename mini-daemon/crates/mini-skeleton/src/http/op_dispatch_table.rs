//! Declarative HTTP op/query dispatch tables backed by `appsdk_table_engine::find_rule`.
//!
//! Replaces all handwritten multi-string routing, alias normalization, status-group
//! filtering, and error-status branches across `mini-skeleton/src/http/`.

use axum::http::StatusCode;
use mini_config::TaskStatus;

fn lookup_target<T: Copy + 'static>(table: &'static [(&'static str, T)], key: &str) -> Option<T> {
    appsdk_table_engine::find_rule(table, |(k, _)| *k == key)
        .ok()
        .flatten()
        .map(|(_, v)| *v)
}

fn table_contains_key(table: &'static [&'static str], key: &str) -> bool {
    appsdk_table_engine::find_rule(table, |k| *k == key)
        .ok()
        .flatten()
        .is_some()
}

// ---------------------------------------------------------------------------
// compat_routes.rs
// ---------------------------------------------------------------------------

// @table:protocols id=http_dispatch.codex_oauth_methods direction=req_out protocol=http_llm_rpc
pub(crate) const CODEX_OAUTH_METHOD_TABLE: &[(&str, &str)] = &[
    ("codex_oauth_import", "oauth.import_local"),
    ("provider.codex_oauth_import", "oauth.import_local"),
    ("codex_oauth_disconnect", "oauth.disconnect"),
    ("provider.codex_oauth_disconnect", "oauth.disconnect"),
    ("codex_oauth_status", "oauth.status"),
    ("provider.codex_oauth_status", "oauth.status"),
    ("codex_oauth_refresh", "oauth.refresh"),
    ("provider.codex_oauth_refresh", "oauth.refresh"),
];

pub(crate) fn map_codex_oauth_method(op: &str) -> Option<&'static str> {
    lookup_target(CODEX_OAUTH_METHOD_TABLE, op)
}

// ---------------------------------------------------------------------------
// legacy_compat.rs
// ---------------------------------------------------------------------------

pub(crate) const TRUTHY_QUERY_FLAG_TABLE: &[&str] = &["true", "1"];

pub(crate) fn is_truthy_query_flag(raw: &str) -> bool {
    table_contains_key(TRUTHY_QUERY_FLAG_TABLE, raw)
}

const ACTIVE_TASK_STATUSES: &[TaskStatus] = &[
    TaskStatus::Running,
    TaskStatus::Queued,
    TaskStatus::Waiting,
    TaskStatus::ReadyForReview,
];

const TERMINAL_TASK_STATUSES: &[TaskStatus] = &[
    TaskStatus::Succeeded,
    TaskStatus::Stopped,
    TaskStatus::Failed,
];

// @table:decisions object=StatusGroupRule module=op_dispatch_table
pub(crate) struct StatusGroupRule {
    pub(crate) group: &'static str,
    pub(crate) statuses: &'static [TaskStatus],
}

pub(crate) const STATUS_GROUP_FILTER_TABLE: &[StatusGroupRule] = &[
    StatusGroupRule { group: "active", statuses: ACTIVE_TASK_STATUSES },
    StatusGroupRule { group: "terminal", statuses: TERMINAL_TASK_STATUSES },
    StatusGroupRule { group: "completed", statuses: TERMINAL_TASK_STATUSES },
];

pub(crate) fn task_matches_status_group(status_group: Option<&str>, status: TaskStatus) -> bool {
    let Some(group) = status_group else {
        return true;
    };
    match appsdk_table_engine::find_rule(STATUS_GROUP_FILTER_TABLE, |r| r.group == group) {
        Ok(Some(rule)) => rule.statuses.contains(&status),
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// op_query_helpers.rs
// ---------------------------------------------------------------------------

// @table:protocols id=http_dispatch.plugin_op_methods direction=req_out protocol=plugin_rpc
pub(crate) const PLUGIN_OP_METHOD_TABLE: &[(&str, &str)] = &[
    ("qqbot.gateway_start", "qqbot.start"),
    ("qqbot.gateway_stop", "qqbot.stop"),
    ("provider.health_probe", "provider.probe"),
    ("provider.oauth_start", "oauth.start"),
    ("provider.oauth_import_local", "oauth.import_local"),
    ("provider.oauth_disconnect", "oauth.disconnect"),
    ("zterm.deliver", "zterm.hub_upload"),
    ("zterm.hub_pull", "zterm.hub_download"),
];

pub(crate) fn resolve_plugin_op_method(op_key: &str) -> &str {
    lookup_target(PLUGIN_OP_METHOD_TABLE, op_key).unwrap_or(op_key)
}

// @table:protocols id=http_dispatch.plugin_query_methods direction=req_out protocol=plugin_rpc
pub(crate) const PLUGIN_QUERY_METHOD_TABLE: &[(&str, &str)] = &[
    ("patrol.jobs", "patrol.list"),
    ("qqbot.status", "qqbot.status"),
    ("provider.quota", "provider.list"),
    ("telemetry.snapshot", "telemetry.collect"),
    ("telemetry.modules", "telemetry.modules"),
    ("telemetry.history", "telemetry.history"),
    ("telemetry.storage", "telemetry.storage_status"),
];

pub(crate) fn resolve_plugin_query_method(route_key: &str) -> &str {
    lookup_target(PLUGIN_QUERY_METHOD_TABLE, route_key).unwrap_or(route_key)
}

// ---------------------------------------------------------------------------
// provider_toml.rs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderKernelOp {
    Upsert,
    Delete,
    SetDefaults,
}

// @table:protocols id=http_dispatch.provider_kernel_ops direction=req_in protocol=http_op
pub(crate) const PROVIDER_KERNEL_OP_TABLE: &[(&str, ProviderKernelOp)] = &[
    ("provider.upsert", ProviderKernelOp::Upsert),
    ("provider.delete", ProviderKernelOp::Delete),
    ("provider.set_defaults", ProviderKernelOp::SetDefaults),
];

pub(crate) fn resolve_provider_kernel_op(op_key: &str) -> Option<ProviderKernelOp> {
    lookup_target(PROVIDER_KERNEL_OP_TABLE, op_key)
}

// ---------------------------------------------------------------------------
// op_kernel_handlers.rs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceProjectOp {
    UpsertWorkspace,
    CreateProject,
    DeleteWorkspace,
    UpdateProject,
    DeleteProject,
}

// @table:protocols id=http_dispatch.workspace_project_ops direction=req_in protocol=http_op
pub(crate) const WORKSPACE_PROJECT_OP_TABLE: &[(&str, WorkspaceProjectOp)] = &[
    ("workspace.create", WorkspaceProjectOp::UpsertWorkspace),
    ("workspace.update", WorkspaceProjectOp::UpsertWorkspace),
    ("workspace.create_project", WorkspaceProjectOp::CreateProject),
    ("workspace.delete", WorkspaceProjectOp::DeleteWorkspace),
    ("project.update", WorkspaceProjectOp::UpdateProject),
    ("project.delete", WorkspaceProjectOp::DeleteProject),
];

pub(crate) fn resolve_workspace_project_op(op_key: &str) -> Option<WorkspaceProjectOp> {
    lookup_target(WORKSPACE_PROJECT_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeSettingsOp {
    SetMode,
    SetBusyInputMode,
    SetMemoryAuditTriggerMode,
    SetBedrockTunables,
    StopIntake,
}

// @table:protocols id=http_dispatch.runtime_settings_ops direction=req_in protocol=http_op
pub(crate) const RUNTIME_SETTINGS_OP_TABLE: &[(&str, RuntimeSettingsOp)] = &[
    ("runtime.set_mode", RuntimeSettingsOp::SetMode),
    ("runtime.set_busy_input_mode", RuntimeSettingsOp::SetBusyInputMode),
    ("runtime.set_memory_audit_trigger_mode", RuntimeSettingsOp::SetMemoryAuditTriggerMode),
    ("runtime.set_bedrock_tunables", RuntimeSettingsOp::SetBedrockTunables),
    ("runtime.stop_intake", RuntimeSettingsOp::StopIntake),
];

pub(crate) fn resolve_runtime_settings_op(op_key: &str) -> Option<RuntimeSettingsOp> {
    lookup_target(RUNTIME_SETTINGS_OP_TABLE, op_key)
}

pub(crate) const BUSY_INPUT_MODE_TABLE: &[&str] = &["steer", "queue"];

pub(crate) fn is_valid_busy_input_mode(mode: &str) -> bool {
    table_contains_key(BUSY_INPUT_MODE_TABLE, mode)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeOp {
    UpdateNickname,
    UpdateOverride,
    RegisterManual,
    Archive,
}

// @table:protocols id=http_dispatch.node_ops direction=req_in protocol=http_op
pub(crate) const NODE_OP_TABLE: &[(&str, NodeOp)] = &[
    ("node.update_nickname", NodeOp::UpdateNickname),
    ("node.update_override", NodeOp::UpdateOverride),
    ("node.register_manual", NodeOp::RegisterManual),
    ("node.archive", NodeOp::Archive),
];

pub(crate) fn resolve_node_op(op_key: &str) -> Option<NodeOp> {
    lookup_target(NODE_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageOp {
    SetDefault,
    ProbeNode,
}

// @table:protocols id=http_dispatch.storage_ops direction=req_in protocol=http_op
pub(crate) const STORAGE_OP_TABLE: &[(&str, StorageOp)] = &[
    ("storage.set_default", StorageOp::SetDefault),
    ("storage.probe_node", StorageOp::ProbeNode),
];

pub(crate) fn resolve_storage_op(op_key: &str) -> Option<StorageOp> {
    lookup_target(STORAGE_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DesignOp {
    Delete,
    LifecycleTransition,
    Interject,
    UpdateParticipants,
    DeliverBug,
    Create,
}

// @table:protocols id=http_dispatch.design_ops direction=req_in protocol=http_op
pub(crate) const DESIGN_OP_TABLE: &[(&str, DesignOp)] = &[
    ("design.delete", DesignOp::Delete),
    ("design.stop", DesignOp::LifecycleTransition),
    ("design.finalize", DesignOp::LifecycleTransition),
    ("design.continue", DesignOp::LifecycleTransition),
    ("design.interject", DesignOp::Interject),
    ("design.update_participants", DesignOp::UpdateParticipants),
    ("design.deliver_bug", DesignOp::DeliverBug),
    ("design.create", DesignOp::Create),
];

pub(crate) fn resolve_design_op(op_key: &str) -> Option<DesignOp> {
    lookup_target(DESIGN_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MiscKernelOp {
    BugDispatchBatch,
    MemoryRevise { resolve_conflict: bool },
    PluginPromote,
    PluginSetAutoEvolve,
    DaemonPermissions { mark_complete: bool },
    DaemonApplyUpdateRestart,
    DaemonRestart,
    SystemSetPowerMode,
    FsOpen,
}

// @table:protocols id=http_dispatch.misc_kernel_ops direction=req_in protocol=http_op
pub(crate) const MISC_KERNEL_OP_TABLE: &[(&str, MiscKernelOp)] = &[
    ("bug.dispatch_batch", MiscKernelOp::BugDispatchBatch),
    ("memory.revise", MiscKernelOp::MemoryRevise { resolve_conflict: false }),
    ("memory_conflict.resolve", MiscKernelOp::MemoryRevise { resolve_conflict: true }),
    ("plugin.promote", MiscKernelOp::PluginPromote),
    ("plugin.set_auto_evolve", MiscKernelOp::PluginSetAutoEvolve),
    ("daemon.permission_activate", MiscKernelOp::DaemonPermissions { mark_complete: false }),
    ("daemon.permissions_complete", MiscKernelOp::DaemonPermissions { mark_complete: true }),
    ("daemon.apply_update_restart", MiscKernelOp::DaemonApplyUpdateRestart),
    ("daemon.restart", MiscKernelOp::DaemonRestart),
    ("system.set_power_mode", MiscKernelOp::SystemSetPowerMode),
    ("fs.open", MiscKernelOp::FsOpen),
];

pub(crate) fn resolve_misc_kernel_op(op_key: &str) -> Option<MiscKernelOp> {
    lookup_target(MISC_KERNEL_OP_TABLE, op_key)
}

// ---------------------------------------------------------------------------
// op_query.rs
// ---------------------------------------------------------------------------

// @table:protocols id=http_dispatch.legacy_op_aliases direction=req_in protocol=http_op
pub(crate) const OP_ALIAS_TABLE: &[(&str, &str)] = &[
    ("task.enqueue", "task.resume"),
    ("task.start", "task.resume"),
    ("task.wait", "task.resume"),
    ("task.complete", "task.resume"),
    ("task.fail", "task.resume"),
    ("bug.start", "bug.update"),
    ("bug.resolve", "bug.update"),
    ("bug.close", "bug.update"),
];

pub(crate) fn canonicalize_op_key(op_key: &str) -> &str {
    lookup_target(OP_ALIAS_TABLE, op_key).unwrap_or(op_key)
}

// @table:decisions object=OpRouteErrorStatusRule module=op_dispatch_table
pub(crate) struct OpRouteErrorStatusRule {
    pub(crate) needle: &'static str,
    pub(crate) status: StatusCode,
}

pub(crate) const OP_ROUTE_ERROR_STATUS_TABLE: &[OpRouteErrorStatusRule] = &[
    OpRouteErrorStatusRule { needle: "GATE_REQUIRES_HUMAN", status: StatusCode::FORBIDDEN },
    OpRouteErrorStatusRule { needle: "PERMISSION", status: StatusCode::FORBIDDEN },
    OpRouteErrorStatusRule { needle: "DISPATCH_HUMAN_CONFIRM_REQUIRED", status: StatusCode::FORBIDDEN },
    OpRouteErrorStatusRule { needle: "DISPATCH_GUARD_UNKNOWN", status: StatusCode::FORBIDDEN },
    OpRouteErrorStatusRule { needle: "DISPATCH_TECH_MASTER_OR_HUMAN_REQUIRED", status: StatusCode::FORBIDDEN },
    OpRouteErrorStatusRule { needle: "DISPATCH_HUMAN_OR_CEO_REQUIRED", status: StatusCode::FORBIDDEN },
    OpRouteErrorStatusRule { needle: "DISPATCH_HUMAN_OR_SENTINEL_REQUIRED", status: StatusCode::FORBIDDEN },
];

pub(crate) fn map_op_route_error_status(err: &str) -> StatusCode {
    match appsdk_table_engine::find_rule(OP_ROUTE_ERROR_STATUS_TABLE, |r| err.contains(r.needle)) {
        Ok(Some(rule)) => rule.status,
        _ => StatusCode::BAD_REQUEST,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KernelResource {
    Task,
    Bug,
    Design,
    Memory,
    Agent,
    ChatQueue,
    Vault,
    Ticket,
    Provider,
    Config,
    Node,
    Storage,
    WorkspaceOrProject,
    Daemon,
    Runtime,
    Plugin,
    SystemOrFs,
    Upgrade,
    HotOverride,
    ApprovalInbox,
}

// @table:protocols id=http_dispatch.kernel_resources direction=req_in protocol=http_op
pub(crate) const KERNEL_RESOURCE_TABLE: &[(&str, KernelResource)] = &[
    ("task", KernelResource::Task),
    ("bug", KernelResource::Bug),
    ("design", KernelResource::Design),
    ("memory", KernelResource::Memory),
    ("memory_conflict", KernelResource::Memory),
    ("agent", KernelResource::Agent),
    ("chat_queue", KernelResource::ChatQueue),
    ("vault", KernelResource::Vault),
    ("ticket", KernelResource::Ticket),
    ("provider", KernelResource::Provider),
    ("config", KernelResource::Config),
    ("node", KernelResource::Node),
    ("storage", KernelResource::Storage),
    ("workspace", KernelResource::WorkspaceOrProject),
    ("project", KernelResource::WorkspaceOrProject),
    ("daemon", KernelResource::Daemon),
    ("runtime", KernelResource::Runtime),
    ("plugin", KernelResource::Plugin),
    ("system", KernelResource::SystemOrFs),
    ("fs", KernelResource::SystemOrFs),
    ("upgrade", KernelResource::Upgrade),
    ("hot_override", KernelResource::HotOverride),
    ("approval_inbox", KernelResource::ApprovalInbox),
];

pub(crate) fn resolve_kernel_resource(resource: &str) -> Option<KernelResource> {
    lookup_target(KERNEL_RESOURCE_TABLE, resource)
}

pub(crate) const TASK_REVIEW_GATE_OPS_TABLE: &[&str] = &[
    "task.close",
    "task.audit",
    "task.batch_review",
];

pub(crate) fn task_op_requires_review_gate(op_key: &str) -> bool {
    table_contains_key(TASK_REVIEW_GATE_OPS_TABLE, op_key)
}

pub(crate) const AGENT_PATH_OPS_TABLE: &[&str] = &["agent.add_path", "agent.remove_path"];

pub(crate) fn is_agent_path_op(op_key: &str) -> bool {
    table_contains_key(AGENT_PATH_OPS_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DaemonKernelOp {
    Rollback,
    LkgPromote,
    Misc,
}

// @table:protocols id=http_dispatch.daemon_kernel_ops direction=req_in protocol=http_op
pub(crate) const DAEMON_KERNEL_OP_TABLE: &[(&str, DaemonKernelOp)] = &[
    ("daemon.rollback", DaemonKernelOp::Rollback),
    ("daemon.lkg_promote", DaemonKernelOp::LkgPromote),
];

fn lookup_or_misc<T: Copy + 'static>(
    table: &'static [(&'static str, T)],
    op_key: &str,
    fallback: T,
    is_misc: fn(MiscKernelOp) -> bool,
) -> Option<T> {
    lookup_target(table, op_key).or_else(|| {
        resolve_misc_kernel_op(op_key)
            .filter(|op| is_misc(*op))
            .map(|_| fallback)
    })
}

pub(crate) fn resolve_daemon_kernel_op(op_key: &str) -> Option<DaemonKernelOp> {
    lookup_or_misc(DAEMON_KERNEL_OP_TABLE, op_key, DaemonKernelOp::Misc, |op| {
        matches!(
            op,
            MiscKernelOp::DaemonPermissions { .. }
                | MiscKernelOp::DaemonApplyUpdateRestart
                | MiscKernelOp::DaemonRestart
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeDispatchOp {
    StopAll,
    ResumeAll,
    ResolveStartupGate,
    StopAgent,
    SetSelfSourceRepo,
    SaveUiState,
    ReloadSettings,
}

// @table:protocols id=http_dispatch.runtime_dispatch_ops direction=req_in protocol=http_op
pub(crate) const RUNTIME_DISPATCH_OP_TABLE: &[(&str, RuntimeDispatchOp)] = &[
    ("runtime.stop_all", RuntimeDispatchOp::StopAll),
    ("runtime.resume_all", RuntimeDispatchOp::ResumeAll),
    ("runtime.resolve_startup_gate", RuntimeDispatchOp::ResolveStartupGate),
    ("runtime.stop_agent", RuntimeDispatchOp::StopAgent),
    ("runtime.set_self_source_repo", RuntimeDispatchOp::SetSelfSourceRepo),
    ("runtime.save_ui_state", RuntimeDispatchOp::SaveUiState),
    ("runtime.ui_state", RuntimeDispatchOp::SaveUiState),
    ("runtime.reload_settings", RuntimeDispatchOp::ReloadSettings),
];

pub(crate) fn resolve_runtime_dispatch_op(op_key: &str) -> Option<RuntimeDispatchOp> {
    lookup_target(RUNTIME_DISPATCH_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PluginKernelOp {
    Rollback,
    Misc,
}

// @table:protocols id=http_dispatch.plugin_kernel_ops direction=req_in protocol=http_op
pub(crate) const PLUGIN_KERNEL_OP_TABLE: &[(&str, PluginKernelOp)] = &[
    ("plugin.rollback", PluginKernelOp::Rollback),
];

pub(crate) fn resolve_plugin_kernel_op(op_key: &str) -> Option<PluginKernelOp> {
    lookup_or_misc(PLUGIN_KERNEL_OP_TABLE, op_key, PluginKernelOp::Misc, |op| {
        matches!(op, MiscKernelOp::PluginPromote | MiscKernelOp::PluginSetAutoEvolve)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentOp {
    Pause,
    AddBoard,
    AddTicket,
    SessionCreate { is_fork: bool },
    SessionArchive,
    SessionRename,
    SessionDelete,
    SessionSelect,
    SessionRestore,
}

// @table:protocols id=http_dispatch.agent_ops direction=req_in protocol=http_op
pub(crate) const AGENT_OP_TABLE: &[(&str, AgentOp)] = &[
    ("agent.pause", AgentOp::Pause),
    ("agent.add_board", AgentOp::AddBoard),
    ("agent.add_ticket", AgentOp::AddTicket),
    ("agent.session_create", AgentOp::SessionCreate { is_fork: false }),
    ("agent.session_fork", AgentOp::SessionCreate { is_fork: true }),
    ("agent.session_archive", AgentOp::SessionArchive),
    ("agent.session_rename", AgentOp::SessionRename),
    ("agent.session_delete", AgentOp::SessionDelete),
    ("agent.session_remove", AgentOp::SessionDelete),
    ("agent.session_select", AgentOp::SessionSelect),
    ("agent.session_restore", AgentOp::SessionRestore),
    ("agent.session_revive", AgentOp::SessionRestore),
];

pub(crate) fn resolve_agent_op(op_key: &str) -> Option<AgentOp> {
    lookup_target(AGENT_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatQueueOp {
    Steer,
    Edit,
    Delete,
    Merge,
}

// @table:protocols id=http_dispatch.chat_queue_ops direction=req_in protocol=http_op
pub(crate) const CHAT_QUEUE_OP_TABLE: &[(&str, ChatQueueOp)] = &[
    ("chat_queue.steer", ChatQueueOp::Steer),
    ("chat_queue.edit", ChatQueueOp::Edit),
    ("chat_queue.delete", ChatQueueOp::Delete),
    ("chat_queue.merge", ChatQueueOp::Merge),
];

pub(crate) fn resolve_chat_queue_op(op_key: &str) -> Option<ChatQueueOp> {
    lookup_target(CHAT_QUEUE_OP_TABLE, op_key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyListResource {
    Ticket,
    Board,
    Task,
    Bug,
    Session,
    Design,
    Memory,
}

pub(crate) const LEGACY_LIST_VIEW_TABLE: &[&str] = &["all", "list"];

// @table:protocols id=http_dispatch.legacy_list_resources direction=req_in protocol=http_query
pub(crate) const LEGACY_LIST_RESOURCE_TABLE: &[(&str, LegacyListResource)] = &[
    ("ticket", LegacyListResource::Ticket),
    ("tickets", LegacyListResource::Ticket),
    ("board", LegacyListResource::Board),
    ("boards", LegacyListResource::Board),
    ("task", LegacyListResource::Task),
    ("tasks", LegacyListResource::Task),
    ("bug", LegacyListResource::Bug),
    ("bugs", LegacyListResource::Bug),
    ("session", LegacyListResource::Session),
    ("sessions", LegacyListResource::Session),
    ("design", LegacyListResource::Design),
    ("designs", LegacyListResource::Design),
    ("memory", LegacyListResource::Memory),
    ("memories", LegacyListResource::Memory),
];

pub(crate) fn resolve_legacy_list_query(resource: &str, view: &str) -> Option<LegacyListResource> {
    if !table_contains_key(LEGACY_LIST_VIEW_TABLE, view) {
        return None;
    }
    lookup_target(LEGACY_LIST_RESOURCE_TABLE, resource)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryRoute {
    RuntimeUiState,
    RuntimeStartupGate,
    AgentSessions,
    ChatQueue,
    DeclarativeTunables,
    ClusterStatus,
    ConnectionRouteStatus,
    CheckpointSearch,
    DaemonPermissions,
    DaemonReleases,
    DaemonSnapshots,
    DesignList,
    MemoryList,
    PluginList,
    PluginRehearsalReceipts,
    ProjectOverview,
    TaskArchived,
    TaskDetail,
    TechMasterHistory,
    TechMasterStatus,
    UpgradeInboxList,
    VaultList,
    FsDirs,
    FsRead,
}

// @table:protocols id=http_dispatch.query_routes direction=req_in protocol=http_query
pub(crate) const QUERY_ROUTE_TABLE: &[(&str, QueryRoute)] = &[
    ("runtime.ui_state", QueryRoute::RuntimeUiState),
    ("runtime.startup_gate", QueryRoute::RuntimeStartupGate),
    ("agent.sessions", QueryRoute::AgentSessions),
    ("chat.queue", QueryRoute::ChatQueue),
    ("bedrock.health", QueryRoute::DeclarativeTunables),
    ("hot_override.status", QueryRoute::DeclarativeTunables),
    ("hot_override.telemetry", QueryRoute::DeclarativeTunables),
    ("runtime.bedrock_tunables", QueryRoute::DeclarativeTunables),
    ("cluster.status", QueryRoute::ClusterStatus),
    ("connection_route.status", QueryRoute::ConnectionRouteStatus),
    ("checkpoint.search", QueryRoute::CheckpointSearch),
    ("daemon.permissions", QueryRoute::DaemonPermissions),
    ("daemon.releases", QueryRoute::DaemonReleases),
    ("daemon.snapshots", QueryRoute::DaemonSnapshots),
    ("design.list", QueryRoute::DesignList),
    ("memory.stored", QueryRoute::MemoryList),
    ("memory.reconcile", QueryRoute::MemoryList),
    ("plugin.list", QueryRoute::PluginList),
    ("plugin.cordis_graph", QueryRoute::PluginList),
    ("plugin.rehearsal_receipts", QueryRoute::PluginRehearsalReceipts),
    ("project.center", QueryRoute::ProjectOverview),
    ("project.overview", QueryRoute::ProjectOverview),
    ("task.archived", QueryRoute::TaskArchived),
    ("task.detail", QueryRoute::TaskDetail),
    ("tech_master_evolution.history", QueryRoute::TechMasterHistory),
    ("tech_master_evolution.status", QueryRoute::TechMasterStatus),
    ("upgrade.inbox_list", QueryRoute::UpgradeInboxList),
    ("vault.list", QueryRoute::VaultList),
    ("fs.dirs", QueryRoute::FsDirs),
    ("fs.read", QueryRoute::FsRead),
    ("fs.raw", QueryRoute::FsRead),
];

pub(crate) fn resolve_query_route(route_key: &str) -> Option<QueryRoute> {
    lookup_target(QUERY_ROUTE_TABLE, route_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_unique_dispatch_rows<T: Copy + 'static>(name: &str, rows: &'static [(&'static str, T)]) {
        for (key, _) in rows {
            let res = appsdk_table_engine::find_rule(rows, |(k, _)| *k == *key);
            assert!(res.is_ok(), "{name} contains ambiguous duplicate key {key}");
            assert!(res.ok().flatten().is_some(), "{name} failed to resolve {key}");
        }
    }

    #[test]
    fn all_dispatch_tables_have_unique_keys_and_expected_mappings() {
        assert_unique_dispatch_rows("CODEX_OAUTH_METHOD_TABLE", CODEX_OAUTH_METHOD_TABLE);
        assert_unique_dispatch_rows("PLUGIN_OP_METHOD_TABLE", PLUGIN_OP_METHOD_TABLE);
        assert_unique_dispatch_rows("PLUGIN_QUERY_METHOD_TABLE", PLUGIN_QUERY_METHOD_TABLE);
        assert_unique_dispatch_rows("PROVIDER_KERNEL_OP_TABLE", PROVIDER_KERNEL_OP_TABLE);
        assert_unique_dispatch_rows("WORKSPACE_PROJECT_OP_TABLE", WORKSPACE_PROJECT_OP_TABLE);
        assert_unique_dispatch_rows("RUNTIME_SETTINGS_OP_TABLE", RUNTIME_SETTINGS_OP_TABLE);
        assert_unique_dispatch_rows("NODE_OP_TABLE", NODE_OP_TABLE);
        assert_unique_dispatch_rows("STORAGE_OP_TABLE", STORAGE_OP_TABLE);
        assert_unique_dispatch_rows("DESIGN_OP_TABLE", DESIGN_OP_TABLE);
        assert_unique_dispatch_rows("MISC_KERNEL_OP_TABLE", MISC_KERNEL_OP_TABLE);
        assert_unique_dispatch_rows("OP_ALIAS_TABLE", OP_ALIAS_TABLE);
        assert_unique_dispatch_rows("KERNEL_RESOURCE_TABLE", KERNEL_RESOURCE_TABLE);
        assert_unique_dispatch_rows("DAEMON_KERNEL_OP_TABLE", DAEMON_KERNEL_OP_TABLE);
        assert_unique_dispatch_rows("RUNTIME_DISPATCH_OP_TABLE", RUNTIME_DISPATCH_OP_TABLE);
        assert_unique_dispatch_rows("PLUGIN_KERNEL_OP_TABLE", PLUGIN_KERNEL_OP_TABLE);
        assert_unique_dispatch_rows("AGENT_OP_TABLE", AGENT_OP_TABLE);
        assert_unique_dispatch_rows("CHAT_QUEUE_OP_TABLE", CHAT_QUEUE_OP_TABLE);
        assert_unique_dispatch_rows("LEGACY_LIST_RESOURCE_TABLE", LEGACY_LIST_RESOURCE_TABLE);
        assert_unique_dispatch_rows("QUERY_ROUTE_TABLE", QUERY_ROUTE_TABLE);

        for rule in STATUS_GROUP_FILTER_TABLE {
            assert!(appsdk_table_engine::find_rule(STATUS_GROUP_FILTER_TABLE, |r| r.group == rule.group).is_ok());
        }
        assert!(is_truthy_query_flag("true"));
        assert!(is_truthy_query_flag("1"));
        assert!(!is_truthy_query_flag("false"));
        assert!(task_matches_status_group(Some("active"), TaskStatus::Running));
        assert!(!task_matches_status_group(Some("active"), TaskStatus::Succeeded));
        assert!(task_matches_status_group(Some("terminal"), TaskStatus::Failed));
        assert!(task_matches_status_group(Some("completed"), TaskStatus::Stopped));
        assert!(task_matches_status_group(Some("unknown"), TaskStatus::Waiting));
        assert!(task_matches_status_group(None, TaskStatus::Queued));
        assert!(is_valid_busy_input_mode("steer"));
        assert!(is_valid_busy_input_mode("queue"));
        assert!(!is_valid_busy_input_mode("drop"));
        assert_eq!(map_op_route_error_status("GATE_REQUIRES_HUMAN:x"), StatusCode::FORBIDDEN);
        assert_eq!(map_op_route_error_status("PERMISSION_DENIED"), StatusCode::FORBIDDEN);
        assert_eq!(map_op_route_error_status("UNKNOWN_OP"), StatusCode::BAD_REQUEST);
        assert_eq!(canonicalize_op_key("task.start"), "task.resume");
        assert_eq!(canonicalize_op_key("bug.resolve"), "bug.update");
        assert_eq!(canonicalize_op_key("task.close"), "task.close");
        assert_eq!(resolve_legacy_list_query("tickets", "list"), Some(LegacyListResource::Ticket));
        assert_eq!(resolve_legacy_list_query("tickets", "detail"), None);
    }
}
