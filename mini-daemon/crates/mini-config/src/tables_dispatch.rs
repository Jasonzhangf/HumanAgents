//! Full 1-to-1 dispatch protocol tables (`@table:protocols`):
//! - `TASK_JOURNAL_EVENT_TABLE` (legacy `journal.jsonl` event -> `TaskStatus`/`TaskStage`/`lease_bump`)
//! - `RESOURCE_OP_DISPATCH_TABLE` (all 145 legacy ops including board & non-blocking ticket ops)
//! - `RESOURCE_QUERY_DISPATCH_TABLE` (all 40 legacy read views from `query_table.rs`)
//! - `HTTP_ROUTE_MANIFEST` (all 100 legacy routes + 14 native `mini-daemon` control plane routes)

use crate::entities::{TaskStage, TaskStatus};

/// One row mapping a persisted `journal.jsonl` event kind to canonical task status/stage projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskJournalEventRule {
    pub kind: &'static str,
    pub target_status: Option<TaskStatus>,
    pub target_stage: Option<TaskStage>,
    pub lease_bump: bool,
    pub updates_checkpoint: bool,
}

// @table:protocols id=mini_config.task_journal_events direction=req_in
pub const TASK_JOURNAL_EVENT_TABLE: &[TaskJournalEventRule] = &[
    TaskJournalEventRule { kind: "task.created", target_status: Some(TaskStatus::Created), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.queued", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.started", target_status: Some(TaskStatus::Running), target_stage: Some(TaskStage::Executing), lease_bump: true, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.waiting", target_status: Some(TaskStatus::Waiting), target_stage: Some(TaskStage::WaitingUser), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.blocked", target_status: Some(TaskStatus::Blocked), target_stage: Some(TaskStage::BlockedEscalated), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.review", target_status: Some(TaskStatus::ReadyForReview), target_stage: Some(TaskStage::ReadyForReview), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.completed", target_status: Some(TaskStatus::Succeeded), target_stage: Some(TaskStage::Closed), lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "task.closed", target_status: Some(TaskStatus::Succeeded), target_stage: Some(TaskStage::Closed), lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "task.failed", target_status: Some(TaskStatus::Failed), target_stage: Some(TaskStage::Closed), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.stopped", target_status: Some(TaskStatus::Stopped), target_stage: None, lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "task.archived", target_status: None, target_stage: Some(TaskStage::Closed), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.unarchived", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.handoff", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: true, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.resumed", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.reopened", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.steered", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "turn.started", target_status: Some(TaskStatus::Running), target_stage: Some(TaskStage::Executing), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "turn.completed", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "tool.call", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "tool.result", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "checkpoint", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "ask.user", target_status: Some(TaskStatus::Waiting), target_stage: Some(TaskStage::WaitingUser), lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "ask.resolved", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.approval_requested", target_status: Some(TaskStatus::Waiting), target_stage: Some(TaskStage::WaitingUser), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.approval_resolved", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "review.receipt", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "steer", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "lease.transferred", target_status: None, target_stage: None, lease_bump: true, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.lease_acquired", target_status: None, target_stage: None, lease_bump: true, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.lease_recovered", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: true, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.lease_released", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.input", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.updated", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.plan_updated", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.retry", target_status: Some(TaskStatus::Queued), target_stage: Some(TaskStage::Dispatching), lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.stalled", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "task.inbox_presented", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "checkpoint.prompt_presented", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "turn.compacted", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: true },
    TaskJournalEventRule { kind: "model.text", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "model.reasoning", target_status: None, target_stage: None, lease_bump: false, updates_checkpoint: false },
    TaskJournalEventRule { kind: "poison.quarantined", target_status: Some(TaskStatus::Blocked), target_stage: Some(TaskStage::BlockedEscalated), lease_bump: true, updates_checkpoint: false },
];

/// Declarative entry for `POST /api/op/{resource}/{id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceOpSpec {
    pub op: &'static str,
    pub resource: &'static str,
    pub handler_plane: &'static str,
    pub guard: &'static str,
}

const fn op_spec(
    op: &'static str,
    resource: &'static str,
    handler_plane: &'static str,
    guard: &'static str,
) -> ResourceOpSpec {
    ResourceOpSpec {
        op,
        resource,
        handler_plane,
        guard,
    }
}

/// All 145 ops from legacy `RESOURCE_OP_CATALOG_ROWS` (zero deferred ops).
// @table:protocols id=mini_config.resource_op_dispatch direction=req_in
pub const RESOURCE_OP_DISPATCH_TABLE: &[ResourceOpSpec] = &[
    // task.* (16)
    op_spec("task.stop", "task", "kernel.entity", "live_task_only"),
    op_spec("task.resume", "task", "kernel.entity", "resumable_task_only"),
    op_spec("task.reopen", "task", "kernel.entity", "terminal_task_only"),
    op_spec("task.close", "task", "kernel.entity", "owner_or_human"),
    op_spec("task.archive", "task", "kernel.store", "terminal_task_only"),
    op_spec("task.unarchive", "task", "kernel.store", "archived_task_only"),
    op_spec("task.remove", "task", "kernel.store", "human_confirmed"),
    op_spec("task.inspect_stall", "task", "kernel.runtime", "readonly_inspect"),
    op_spec("task.audit", "task", "kernel.runtime", "project_scoped"),
    op_spec("task.batch_review", "task", "kernel.runtime", "project_scoped"),
    op_spec("task.audit_rework", "task", "kernel.runtime", "project_scoped"),
    op_spec("task.switch_model", "task", "kernel.runtime", "provider_configured"),
    op_spec("task.approve", "task", "kernel.hitl", "human_or_approver"),
    op_spec("task.approval_audit", "task", "kernel.hitl", "readonly_inspect"),
    op_spec("task.checkpoint_edit", "task", "kernel.store", "task_exists"),
    op_spec("task.checkpoint_remove", "task", "kernel.store", "task_exists"),
    // ticket.* (5 — non-blocking automated ticket lifecycle)
    op_spec("ticket.triage", "ticket", "kernel.entity", "project_scoped"),
    op_spec("ticket.update", "ticket", "kernel.entity", "project_scoped"),
    op_spec("ticket.resolve", "ticket", "kernel.entity", "non_blocking_ticket_fsm"),
    op_spec("ticket.reject", "ticket", "kernel.entity", "non_blocking_ticket_fsm"),
    op_spec("ticket.audit", "ticket", "kernel.runtime", "readonly_inspect"),
    // bug.* (6)
    op_spec("bug.create", "bug", "kernel.store", "project_scoped"),
    op_spec("bug.update", "bug", "kernel.store", "project_scoped"),
    op_spec("bug.reopen", "bug", "kernel.store", "project_scoped"),
    op_spec("bug.review", "bug", "kernel.runtime", "project_scoped"),
    op_spec("bug.dispatch_ticket", "bug", "kernel.runtime", "project_scoped"),
    op_spec("bug.dispatch_batch", "bug", "kernel.runtime", "project_scoped"),
    // design.* (8)
    op_spec("design.create", "design", "kernel.store", "project_scoped"),
    op_spec("design.stop", "design", "kernel.runtime", "design_exists"),
    op_spec("design.finalize", "design", "kernel.runtime", "design_exists"),
    op_spec("design.continue", "design", "kernel.runtime", "design_exists"),
    op_spec("design.interject", "design", "kernel.runtime", "design_exists"),
    op_spec("design.delete", "design", "kernel.store", "human_confirmed"),
    op_spec("design.deliver_bug", "design", "kernel.store", "design_approved"),
    op_spec("design.update_participants", "design", "kernel.store", "design_exists"),
    // memory.* & memory_conflict.* (7)
    op_spec("memory.approve", "memory", "kernel.store", "human_only"),
    op_spec("memory.remove", "memory", "kernel.store", "human_only"),
    op_spec("memory.revise", "memory", "kernel.store", "human_only"),
    op_spec("memory.review", "memory", "kernel.runtime", "readonly_review"),
    op_spec("memory.reconcile_run", "memory", "kernel.runtime", "human_or_sentinel"),
    op_spec("memory.flush_rejection_reflection", "memory", "kernel.store", "human_or_sentinel"),
    op_spec("memory_conflict.resolve", "memory_conflict", "kernel.store", "human_only"),
    // approval_inbox.* (1)
    op_spec("approval_inbox.resolve", "approval_inbox", "kernel.hitl", "human_only"),
    // patrol.* (4)
    op_spec("patrol.create", "patrol", "plugin-patrol", "global_patrol_singleton"),
    op_spec("patrol.update", "patrol", "plugin-patrol", "global_patrol_singleton"),
    op_spec("patrol.trigger", "patrol", "plugin-patrol", "global_patrol_singleton"),
    op_spec("patrol.delete", "patrol", "plugin-patrol", "global_patrol_singleton"),
    // telemetry.* (8)
    op_spec("telemetry.collect", "telemetry", "plugin-telemetry", "project_scoped"),
    op_spec("telemetry.module_register", "telemetry", "plugin-telemetry", "human_or_tech_master"),
    op_spec("telemetry.module_toggle", "telemetry", "plugin-telemetry", "human_or_tech_master"),
    op_spec("telemetry.module_remove", "telemetry", "plugin-telemetry", "human_or_tech_master"),
    op_spec("telemetry.configure_storage", "telemetry", "plugin-telemetry", "human_only"),
    op_spec("telemetry.push_hub", "telemetry", "plugin-telemetry", "project_scoped"),
    op_spec("telemetry.pull_hub", "telemetry", "plugin-telemetry", "project_scoped"),
    op_spec("telemetry.relay_pull", "telemetry", "plugin-telemetry", "project_scoped"),
    // project.* (6)
    op_spec("project.review", "project", "kernel.runtime", "project_scoped"),
    op_spec("project.audit_dead_upstream", "project", "kernel.runtime", "project_scoped"),
    op_spec("project.swarm_post", "project", "kernel.store", "project_scoped"),
    op_spec("project.pause", "project", "kernel.runtime", "project_scoped"),
    op_spec("project.update", "project", "kernel.store", "project_scoped"),
    op_spec("project.delete", "project", "kernel.store", "human_confirmed"),
    // agent.* (17)
    op_spec("agent.pause", "agent", "kernel.runtime", "agent_scoped"),
    op_spec("agent.runtime", "agent", "kernel.runtime", "agent_scoped"),
    op_spec("agent.add_path", "agent", "kernel.store", "host_safety_guard"),
    op_spec("agent.remove_path", "agent", "kernel.store", "agent_scoped"),
    op_spec("agent.session_create", "agent", "kernel.store", "user_facing_session"),
    op_spec("agent.session_select", "agent", "kernel.store", "user_facing_session"),
    op_spec("agent.session_revive", "agent", "kernel.store", "user_facing_session"),
    op_spec("agent.session_rename", "agent", "kernel.store", "user_facing_session"),
    op_spec("agent.session_archive", "agent", "kernel.store", "non_main_session"),
    op_spec("agent.session_restore", "agent", "kernel.store", "user_facing_session"),
    op_spec("agent.session_delete", "agent", "kernel.store", "non_main_session"),
    op_spec("agent.session_remove", "agent", "kernel.store", "non_main_session"),
    op_spec("agent.session_fork", "agent", "kernel.store", "user_facing_session"),
    op_spec("agent.session_rerun", "agent", "kernel.runtime", "user_facing_session"),
    op_spec("agent.add_board", "agent", "kernel.store", "project_scoped"),
    op_spec("agent.add_ticket", "agent", "kernel.store", "project_scoped"),
    op_spec("agent.comm", "agent", "kernel.runtime", "project_scoped"),
    // chat_queue.* (4)
    op_spec("chat_queue.steer", "chat_queue", "kernel.runtime", "agent_scoped"),
    op_spec("chat_queue.edit", "chat_queue", "kernel.store", "agent_scoped"),
    op_spec("chat_queue.delete", "chat_queue", "kernel.store", "agent_scoped"),
    op_spec("chat_queue.merge", "chat_queue", "kernel.store", "agent_scoped"),
    // node.* (4)
    op_spec("node.update_nickname", "node", "kernel.store", "human_only"),
    op_spec("node.update_override", "node", "kernel.store", "human_only"),
    op_spec("node.register_manual", "node", "kernel.store", "human_only"),
    op_spec("node.archive", "node", "kernel.store", "human_only"),
    // storage.* (2)
    op_spec("storage.set_default", "storage", "kernel.store", "human_only"),
    op_spec("storage.probe_node", "storage", "kernel.runtime", "human_only"),
    // vault.* (2)
    op_spec("vault.save", "vault", "kernel.store", "human_only"),
    op_spec("vault.delete", "vault", "kernel.store", "human_only"),
    // daemon.* (7)
    op_spec("daemon.permission_activate", "daemon", "kernel.runtime", "human_only"),
    op_spec("daemon.permissions_complete", "daemon", "kernel.runtime", "human_only"),
    op_spec("daemon.restart", "daemon", "kernel.runtime", "human_only"),
    op_spec("daemon.rollback", "daemon", "kernel.rollback", "human_only"),
    op_spec("daemon.reverse_rollback", "daemon", "kernel.rollback", "human_only"),
    op_spec("daemon.lkg_promote", "daemon", "kernel.rollback", "human_only"),
    op_spec("daemon.apply_update_restart", "daemon", "kernel.rollback", "human_only"),
    // cluster.* & connection_route.* (4)
    op_spec("cluster.promote", "cluster", "kernel.runtime", "human_only"),
    op_spec("cluster.designate_ceo", "cluster", "kernel.runtime", "human_only"),
    op_spec("connection_route.update_policy", "connection_route", "kernel.store", "human_only"),
    op_spec("connection_route.probe", "connection_route", "kernel.runtime", "human_only"),
    // hot_override.*, plugin.*, upgrade.* (8)
    op_spec("hot_override.manage", "hot_override", "kernel.declarative", "tech_master_or_human"),
    op_spec("plugin.stage", "plugin", "kernel.plugin_host", "tech_master_or_human"),
    op_spec("plugin.rehearse", "plugin", "kernel.plugin_host", "tech_master_or_human"),
    op_spec("plugin.promote", "plugin", "kernel.plugin_host", "rehearsal_receipt_passed"),
    op_spec("plugin.rollback", "plugin", "kernel.rollback", "lkg_available"),
    op_spec("plugin.set_auto_evolve", "plugin", "kernel.plugin_host", "human_only"),
    op_spec("upgrade.approve", "upgrade", "kernel.plugin_host", "human_ui_only"),
    op_spec("upgrade.reject", "upgrade", "kernel.plugin_host", "human_ui_only"),
    // qqbot.* (8)
    op_spec("qqbot.qr_start", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.qr_cancel", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.pair_code", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.gateway_start", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.gateway_stop", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.select_bot", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.remove_bot", "qqbot", "plugin-qqbot", "human_only"),
    op_spec("qqbot.send", "qqbot", "plugin-qqbot", "configured_channel_only"),
    // provider.* (9)
    op_spec("provider.upsert", "provider", "kernel.store", "human_only"),
    op_spec("provider.set_defaults", "provider", "kernel.store", "human_only"),
    op_spec("provider.delete", "provider", "kernel.store", "human_only"),
    op_spec("provider.discover_models", "provider", "plugin-http-llm", "human_only"),
    op_spec("provider.probe", "provider", "plugin-http-llm", "human_only"),
    op_spec("provider.health_probe", "provider", "plugin-http-llm", "human_only"),
    op_spec("provider.oauth_start", "provider", "plugin-http-llm", "human_only"),
    op_spec("provider.oauth_import_local", "provider", "plugin-http-llm", "human_only"),
    op_spec("provider.oauth_disconnect", "provider", "plugin-http-llm", "human_only"),
    // stats.* (2)
    op_spec("stats.add_cache_pattern", "stats", "kernel.store", "human_only"),
    op_spec("stats.remove_cache_pattern", "stats", "kernel.store", "human_only"),
    // runtime.* (12)
    op_spec("runtime.set_mode", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.set_busy_input_mode", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.set_memory_audit_trigger_mode", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.set_self_source_repo", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.set_bedrock_tunables", "runtime", "kernel.declarative", "human_or_tech_master"),
    op_spec("runtime.reload_settings", "runtime", "kernel.declarative", "human_only"),
    op_spec("runtime.save_ui_state", "runtime", "kernel.store", "human_only"),
    op_spec("runtime.resolve_startup_gate", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.stop_all", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.resume_all", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.stop_agent", "runtime", "kernel.runtime", "human_only"),
    op_spec("runtime.stop_intake", "runtime", "kernel.runtime", "human_only"),
    // config.*, fs.*, zterm.*, workspace.*, system.* (13)
    op_spec("config.set_playground", "config", "kernel.store", "human_only"),
    op_spec("fs.open", "fs", "kernel.fs", "workspace_doc_scope"),
    op_spec("zterm.login", "zterm", "plugin-zterm", "human_only"),
    op_spec("zterm.logout", "zterm", "plugin-zterm", "human_only"),
    op_spec("zterm.deliver", "zterm", "plugin-zterm", "project_scoped"),
    op_spec("zterm.hub_pull", "zterm", "plugin-zterm", "project_scoped"),
    op_spec("zterm.exec", "zterm", "plugin-zterm", "host_safety_guard"),
    op_spec("workspace.create", "workspace", "kernel.store", "human_or_ceo"),
    op_spec("workspace.update", "workspace", "kernel.store", "human_or_ceo"),
    op_spec("workspace.delete", "workspace", "kernel.store", "human_confirmed"),
    op_spec("workspace.create_project", "workspace", "kernel.store", "human_or_ceo"),
    op_spec("system.set_power_mode", "system", "kernel.runtime", "human_only"),
    op_spec("system.upload_inbound_file", "system", "kernel.store", "workspace_doc_scope"),
];

/// Declarative entry for `GET /api/query/{resource}/{view}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceQuerySpec {
    pub route: &'static str,
    pub object: &'static str,
    pub handler_plane: &'static str,
    pub guard: &'static str,
}

const fn query_spec(
    route: &'static str,
    object: &'static str,
    handler_plane: &'static str,
    guard: &'static str,
) -> ResourceQuerySpec {
    ResourceQuerySpec {
        route,
        object,
        handler_plane,
        guard,
    }
}

/// All 40 non-board/non-ticket read views from legacy `RESOURCE_QUERY_ROUTES`.
// @table:protocols id=mini_config.resource_query_dispatch direction=req_in
pub const RESOURCE_QUERY_DISPATCH_TABLE: &[ResourceQuerySpec] = &[
    query_spec("agent.sessions", "Session", "kernel.store", "readonly_query"),
    query_spec("bedrock.health", "DeclarativeBundle", "kernel.runtime", "readonly_query"),
    query_spec("chat.queue", "Session", "kernel.store", "readonly_query"),
    query_spec("checkpoint.search", "Checkpoint", "kernel.store", "readonly_query"),
    query_spec("cluster.status", "Workspace", "kernel.runtime", "readonly_query"),
    query_spec("connection_route.status", "Workspace", "kernel.runtime", "readonly_query"),
    query_spec("daemon.permissions", "Workspace", "kernel.runtime", "readonly_query"),
    query_spec("daemon.releases", "DynamicPlugin", "kernel.rollback", "readonly_query"),
    query_spec("daemon.snapshots", "DynamicPlugin", "kernel.store", "readonly_query"),
    query_spec("design.list", "DesignSession", "kernel.store", "readonly_query"),
    query_spec("fs.dirs", "Workspace", "kernel.fs", "readonly_fs_browse"),
    query_spec("fs.read", "Workspace", "kernel.fs", "workspace_doc_scope"),
    query_spec("fs.raw", "Workspace", "kernel.fs", "workspace_doc_scope"),
    query_spec("hot_override.status", "DeclarativeBundle", "kernel.declarative", "readonly_query"),
    query_spec("hot_override.telemetry", "DeclarativeBundle", "kernel.declarative", "readonly_query"),
    query_spec("memory.reconcile", "MemoryEntry", "kernel.store", "readonly_query"),
    query_spec("memory.stored", "MemoryEntry", "kernel.store", "readonly_query"),
    query_spec("patrol.jobs", "Workspace", "plugin-patrol", "readonly_query"),
    query_spec("telemetry.snapshot", "Workspace", "plugin-telemetry", "readonly_query"),
    query_spec("telemetry.modules", "Workspace", "plugin-telemetry", "readonly_query"),
    query_spec("telemetry.history", "Workspace", "plugin-telemetry", "readonly_query"),
    query_spec("telemetry.storage", "Workspace", "plugin-telemetry", "readonly_query"),
    query_spec("plugin.cordis_graph", "DynamicPlugin", "kernel.plugin_host", "readonly_query"),
    query_spec("plugin.list", "DynamicPlugin", "kernel.plugin_host", "readonly_query"),
    query_spec("plugin.rehearsal_receipts", "DynamicPlugin", "kernel.plugin_host", "readonly_query"),
    query_spec("project.center", "Workspace", "kernel.store", "readonly_query"),
    query_spec("project.overview", "Workspace", "kernel.store", "readonly_query"),
    query_spec("provider.quota", "Workspace", "plugin-http-llm", "readonly_query"),
    query_spec("qqbot.status", "Workspace", "plugin-qqbot", "readonly_query"),
    query_spec("runtime.bedrock_tunables", "DeclarativeBundle", "kernel.declarative", "readonly_query"),
    query_spec("runtime.startup_gate", "Workspace", "kernel.runtime", "readonly_query"),
    query_spec("runtime.ui_state", "Workspace", "kernel.store", "readonly_query"),
    query_spec("task.archived", "Task", "kernel.store", "readonly_query"),
    query_spec("task.detail", "Task", "kernel.store", "readonly_query"),
    query_spec("tech_master_evolution.history", "DynamicPlugin", "kernel.store", "readonly_query"),
    query_spec("tech_master_evolution.status", "DynamicPlugin", "kernel.store", "readonly_query"),
    query_spec("upgrade.inbox_list", "UpgradeInbox", "kernel.plugin_host", "readonly_query"),
    query_spec("vault.list", "Workspace", "kernel.store", "redacted_vault_readonly"),
    query_spec("zterm.deliveries", "Workspace", "plugin-zterm", "readonly_query"),
    query_spec("zterm.file_hub", "Workspace", "plugin-zterm", "readonly_query"),
    query_spec("zterm.machines", "Workspace", "plugin-zterm", "readonly_query"),
    query_spec("zterm.sessions", "Workspace", "plugin-zterm", "readonly_query"),
    query_spec("zterm.status", "Workspace", "plugin-zterm", "readonly_query"),
    query_spec("zterm.targets", "Workspace", "plugin-zterm", "readonly_query"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpRouteSpec {
    pub method: &'static str,
    pub path: &'static str,
    pub canonical_op: &'static str,
    pub channel_scope: &'static str,
}

const fn route_spec(
    path: &'static str,
    method: &'static str,
    canonical_op: &'static str,
    channel_scope: &'static str,
) -> HttpRouteSpec {
    HttpRouteSpec {
        method,
        path,
        canonical_op,
        channel_scope,
    }
}

/// Complete HTTP route manifest: all 100 routes from legacy `ha-server`
/// (including `/api/projects/{project_id}/swarm-board`) plus 14 native `mini-daemon`
/// declarative/plugin/rollback control-plane routes.
// @table:protocols id=mini_config.http_routes direction=req_in protocol=http_route
pub const HTTP_ROUTE_MANIFEST: &[HttpRouteSpec] = &[
    // Unified Command & Query Gateways (2)
    route_spec("/api/op/{resource}/{id}", "POST", "entity.op", "gateway"),
    route_spec("/api/query/{resource}/{view}", "GET", "entity.query", "gateway"),
    // ACP, Cluster Nodes & OTA Release Plane (17)
    route_spec("/acp", "POST", "acp.rpc", "acp"),
    route_spec("/acp/events", "GET", "acp.events", "acp"),
    route_spec("/api/meta", "GET", "system.meta", "public"),
    route_spec("/api/nodes", "GET", "cluster.nodes", "cluster"),
    route_spec("/api/nodes/metrics", "GET", "cluster.nodes_metrics", "cluster"),
    route_spec("/api/nodes/{node_id}/proxy/{*rest}", "ANY", "cluster.node_proxy", "cluster"),
    route_spec("/api/nodes/{node_id}/upgrade", "POST", "cluster.node_upgrade", "admin"),
    route_spec("/api/nodes/upgrade-all", "POST", "cluster.upgrade_all", "admin"),
    route_spec("/api/daemon/releases/artifacts", "GET", "daemon.releases_list", "admin"),
    route_spec("/api/daemon/releases/artifacts/{os}/{arch}", "PUT", "daemon.releases_put", "admin"),
    route_spec("/api/daemon/releases/download/{os}/{arch}", "GET", "daemon.releases_download", "admin"),
    route_spec("/api/daemon/releases/ui-bundle", "GET", "daemon.releases_ui_bundle", "public"),
    route_spec("/api/daemon/update/status", "GET", "daemon.update_status", "admin"),
    route_spec("/api/daemon/update/stage", "POST", "daemon.update_stage", "admin"),
    route_spec("/api/daemon/update/notify", "POST", "daemon.update_notify", "admin"),
    route_spec("/api/daemon/update/pull", "POST", "daemon.update_pull", "admin"),
    route_spec("/api/daemon/upgrade", "POST", "daemon.upgrade", "admin"),
    // Cluster, QQBot, Patrol & Browser Edge Plane (10)
    route_spec("/api/cluster/envelope", "POST", "cluster.envelope", "cluster"),
    route_spec("/api/cluster/provider-error", "POST", "cluster.provider_error", "cluster"),
    route_spec("/api/qqbot/inbound", "POST", "qqbot.inbound", "plugin-qqbot"),
    route_spec("/api/patrol/{project_id}/receive", "POST", "patrol.receive", "plugin-patrol"),
    route_spec("/api/patrol/events", "GET/POST", "patrol.events", "plugin-patrol"),
    route_spec("/api/telemetry/snapshot", "GET", "telemetry.snapshot", "plugin-telemetry"),
    route_spec("/api/telemetry/modules", "GET", "telemetry.modules", "plugin-telemetry"),
    route_spec("/api/telemetry/history", "GET", "telemetry.history", "plugin-telemetry"),
    route_spec("/api/telemetry/storage", "GET", "telemetry.storage", "plugin-telemetry"),
    route_spec("/api/browser/nodes", "GET", "browser.nodes", "plugin-browser"),
    route_spec("/api/browser/op", "POST", "browser.op", "plugin-browser"),
    route_spec("/api/browser/frame", "GET", "browser.frame", "plugin-browser"),
    route_spec("/api/browser/input", "POST", "browser.input", "plugin-browser"),
    route_spec("/api/browser/takeover-intent", "POST", "browser.takeover_intent", "plugin-browser"),
    // System, Governance, Providers & Metrics (12)
    route_spec("/api/health", "GET", "system.health", "public"),
    route_spec("/api/liveness", "GET", "system.liveness", "public"),
    route_spec("/api/state/snapshot", "GET", "state.snapshot", "public"),
    route_spec("/api/runtime/status", "GET", "runtime.status", "public"),
    route_spec("/api/events", "GET", "sse.stream", "public"),
    route_spec("/api/providers", "GET", "provider.list", "public"),
    route_spec("/api/providers/health", "GET", "provider.health", "public"),
    route_spec("/api/stats/usage", "GET", "stats.usage", "public"),
    route_spec("/api/system/metrics", "GET", "system.metrics", "public"),
    route_spec("/api/system/ui-schema", "GET", "system.ui_schema", "public"),
    route_spec("/api/projects/{project_id}/swarm-board", "GET", "board.scoped_read", "public"),
    route_spec("/api/safety-guard", "GET/PUT", "governance.safety_guard", "admin"),
    // Android & Virtual Screen Edge Plane (22)
    route_spec("/api/android/storage-policy", "GET/PUT", "android.storage_policy", "plugin-cua"),
    route_spec("/api/android/storage/usage", "GET", "android.storage_usage", "plugin-cua"),
    route_spec("/api/android/storage/list", "POST", "android.storage_list", "plugin-cua"),
    route_spec("/api/android/storage/read", "POST", "android.storage_read", "plugin-cua"),
    route_spec("/api/android/storage/cleanup", "POST", "android.storage_cleanup", "plugin-cua"),
    route_spec("/api/android/device-security", "GET/PUT", "android.device_security", "plugin-cua"),
    route_spec("/api/android/sandbox/status", "GET", "android.sandbox_status", "plugin-cua"),
    route_spec("/api/android/sandbox/toggle", "POST", "android.sandbox_toggle", "plugin-cua"),
    route_spec("/api/android/sandbox/exec", "POST", "android.sandbox_exec", "plugin-cua"),
    route_spec("/api/android/sandbox/mirror", "POST", "android.sandbox_mirror", "plugin-cua"),
    route_spec("/api/android/sandbox/reset", "POST", "android.sandbox_reset", "plugin-cua"),
    route_spec("/api/android/a11y/status", "GET", "android.a11y_status", "plugin-cua"),
    route_spec("/api/android/a11y/action", "POST", "android.a11y_action", "plugin-cua"),
    route_spec("/api/android/browser/status", "GET", "android.browser_status", "plugin-cua"),
    route_spec("/api/android/browser/op", "POST", "android.browser_op", "plugin-cua"),
    route_spec("/api/android/browser/search", "POST", "android.browser_search", "plugin-cua"),
    route_spec("/api/vscreen/status", "GET", "vscreen.status", "plugin-cua"),
    route_spec("/api/vscreen/create", "POST", "vscreen.create", "plugin-cua"),
    route_spec("/api/vscreen/destroy", "POST", "vscreen.destroy", "plugin-cua"),
    route_spec("/api/vscreen/launch", "POST", "vscreen.launch", "plugin-cua"),
    route_spec("/api/vscreen/observe", "POST", "vscreen.observe", "plugin-cua"),
    route_spec("/api/vscreen/act", "POST", "vscreen.act", "plugin-cua"),
    // ZTerm & MCP Plane (18)
    route_spec("/api/zterm/status", "GET", "zterm.status", "plugin-zterm"),
    route_spec("/api/zterm/login", "POST", "zterm.login", "plugin-zterm"),
    route_spec("/api/zterm/logout", "POST", "zterm.logout", "plugin-zterm"),
    route_spec("/api/zterm/machines", "GET", "zterm.machines", "plugin-zterm"),
    route_spec("/api/zterm/exec", "POST", "zterm.exec", "plugin-zterm"),
    route_spec("/api/zterm/peer-exec", "POST", "zterm.peer_exec", "plugin-zterm"),
    route_spec("/api/mcp/servers", "GET", "mcp.servers_list", "plugin-mcp"),
    route_spec("/api/skills", "GET", "skills.list", "public"),
    route_spec("/api/mcp/servers/{name}", "PUT/DELETE", "mcp.server_mutate", "plugin-mcp"),
    route_spec("/api/mcp/servers/{name}/probe", "POST", "mcp.server_probe", "plugin-mcp"),
    route_spec("/api/mcp/servers/{name}/events", "GET", "mcp.server_events", "plugin-mcp"),
    route_spec("/api/mcp/event-subscriptions", "GET/POST", "mcp.subscriptions", "plugin-mcp"),
    route_spec("/api/mcp/event-subscriptions/{id}", "DELETE", "mcp.subscription_delete", "plugin-mcp"),
    route_spec("/api/mcp/event-subscriptions/{id}/pause", "POST", "mcp.subscription_pause", "plugin-mcp"),
    route_spec("/api/mcp/event-subscriptions/{id}/resume", "POST", "mcp.subscription_resume", "plugin-mcp"),
    route_spec("/api/mcp/webhooks/{subscription_id}", "POST", "mcp.webhook_ingress", "plugin-mcp"),
    route_spec("/api/mcp/external-candidates", "GET", "mcp.external_candidates", "plugin-mcp"),
    route_spec("/api/mcp/import", "POST", "mcp.import", "plugin-mcp"),
    // Workspaces, Agents, Approvals, Memory, Bugs, Designs, Tasks, Chat & Static UI (19)
    route_spec("/api/workspaces", "GET", "workspace.list", "public"),
    route_spec("/api/agents/{key}/state", "GET", "agent.state", "public"),
    route_spec("/api/agents/{key}/debug-context", "GET", "agent.debug_context", "public"),
    route_spec("/api/agents/{key}/paths", "GET", "agent.paths", "public"),
    route_spec("/api/approvals/inbox", "GET", "approval.inbox", "public"),
    route_spec("/api/memory/pending", "GET", "memory.pending", "public"),
    route_spec("/api/bugs", "GET", "bug.list", "public"),
    route_spec("/api/designs/{design_id}/document", "GET", "design.document", "public"),
    route_spec("/api/tasks", "GET/POST", "task.collection", "public"),
    route_spec("/api/tasks/{id}", "GET", "task.get", "public"),
    route_spec("/api/tasks/{id}/kernel-tool", "POST", "task.kernel_tool", "public"),
    route_spec("/api/tasks/{id}/steer", "POST", "task.steer", "public"),
    route_spec("/api/tasks/{id}/journal", "GET", "task.journal", "public"),
    route_spec("/api/checkpoints/backfill-three-tier", "POST", "checkpoint.backfill", "admin"),
    route_spec("/api/chat", "POST", "chat.post", "public"),
    route_spec("/api/chat/history", "GET", "chat.history", "public"),
    route_spec("/api/chat/sessions/search", "GET", "chat.sessions_search", "public"),
    route_spec("/", "GET", "ui.index", "public"),
    route_spec("/updates/{file}", "GET", "ui.update_artifact", "public"),
    // Mini-Daemon Native Declarative / Plugin / Rollback Control Plane (14)
    route_spec("/api/declarative/status", "GET", "declarative.status", "admin"),
    route_spec("/api/declarative/reload", "POST", "declarative.reload", "admin"),
    route_spec("/api/declarative/rollback", "POST", "declarative.rollback", "admin"),
    route_spec("/api/rollback/force", "POST", "rollback.force", "admin"),
    route_spec("/api/plugins", "GET", "plugin.list", "admin"),
    route_spec("/api/plugins/{id}/stage", "POST", "plugin.stage", "admin"),
    route_spec("/api/plugins/{id}/rehearse", "POST", "plugin.rehearse", "admin"),
    route_spec("/api/plugins/{id}/promote", "POST", "plugin.promote", "admin"),
    route_spec("/api/plugins/{id}/rollback", "POST", "plugin.rollback", "admin"),
    route_spec("/api/plugins/{id}/unload", "POST", "plugin.unload", "admin"),
    route_spec("/api/plugins/{id}/wasm/eval", "POST", "plugin.wasm_eval", "admin"),
    route_spec("/api/plugins/{id}/rpc", "POST", "plugin.rpc", "admin"),
    route_spec("/api/upgrades", "GET/POST", "upgrade.inbox", "admin"),
    route_spec("/api/ui/swap", "POST", "ui.swap", "admin"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NnCodeOpSpec {
    pub op: &'static str,
    pub subcmd: &'static str,
    pub required_flag: Option<&'static str>,
    pub allow_fallback_scan: bool,
}

const fn nn_code_op(
    op: &'static str,
    subcmd: &'static str,
    required_flag: Option<&'static str>,
    allow_fallback_scan: bool,
) -> NnCodeOpSpec {
    NnCodeOpSpec {
        op,
        subcmd,
        required_flag,
        allow_fallback_scan,
    }
}

// @table:protocols id=mini_config.nn_code_ops direction=req_out protocol=nn_code_cli
pub const NN_CODE_OP_TABLE: &[NnCodeOpSpec] = &[
    nn_code_op("search", "search", Some("--pattern"), true),
    nn_code_op("symbols", "symbols", None, false),
    nn_code_op("discover-verify", "discover-verify", Some("--symbol"), false),
    nn_code_op("discover_verify", "discover-verify", Some("--symbol"), false),
    nn_code_op("calls", "calls", Some("--symbol"), false),
    nn_code_op("value-flow", "value-flow", Some("--symbol"), false),
    nn_code_op("value_flow", "value-flow", Some("--symbol"), false),
    nn_code_op("unused", "unused", Some("--symbol"), false),
    nn_code_op("ast", "ast", Some("--pattern"), false),
    nn_code_op("check", "check", None, false),
    nn_code_op("files", "files", None, false),
    nn_code_op("slice", "slice", Some("--range"), false),
    nn_code_op("diff-impact", "diff-impact", None, false),
    nn_code_op("diff_impact", "diff-impact", None, false),
];

// @table:decisions id=mini_config.plugin_rpc_timeout object=PluginRpcTimeout
pub const PLUGIN_RPC_TIMEOUT_TABLE: &[(&str, u64)] = &[
    ("plugin-zterm", 120),
    ("plugin-browser", 90),
    ("plugin-mcp", 60),
    ("plugin-cua", 60),
    ("plugin-telemetry", 60),
];

// @table:protocols id=mini_config.schedule_op_methods direction=req_out protocol=patrol_rpc
pub const SCHEDULE_OP_METHOD_TABLE: &[(&str, &str)] = &[
    ("timers.create", "timers.create"),
    ("timer.create", "timers.create"),
    ("timers.cancel", "timers.cancel"),
    ("timer.cancel", "timers.cancel"),
    ("timers.list", "timers.list"),
    ("timer.list", "timers.list"),
    ("timers.due_check", "timers.due_check"),
    ("timer.due_check", "timers.due_check"),
    ("patrol.status", "patrol.status"),
    ("status", "patrol.status"),
    ("patrol.list", "patrol.list"),
    ("list", "patrol.list"),
    ("patrol.create", "patrol.create"),
    ("create", "patrol.create"),
    ("patrol.update", "patrol.update"),
    ("update", "patrol.update"),
    ("patrol.toggle", "patrol.toggle"),
    ("toggle", "patrol.toggle"),
    ("patrol.delete", "patrol.delete"),
    ("delete", "patrol.delete"),
    ("patrol.trigger_now", "patrol.trigger_now"),
    ("patrol.trigger", "patrol.trigger_now"),
    ("trigger", "patrol.trigger_now"),
    ("trigger_now", "patrol.trigger_now"),
    ("patrol.emit", "patrol.emit"),
    ("emit", "patrol.emit"),
    ("patrol.receive", "patrol.receive"),
    ("receive", "patrol.receive"),
];

// @table:protocols id=mini_config.zterm_exec_methods direction=req_out protocol=zterm_rpc
pub const ZTERM_EXEC_METHOD_TABLE: &[(&str, &str)] = &[
    ("zterm.exec", "zterm.exec"),
    ("exec", "zterm.exec"),
    ("zterm.status", "zterm.status"),
    ("zterm.devices", "zterm.devices"),
    ("devices", "zterm.devices"),
    ("zterm.sessions", "zterm.sessions"),
    ("sessions", "zterm.sessions"),
    ("zterm.create_session", "zterm.create_session"),
    ("create_session", "zterm.create_session"),
    ("zterm.close_session", "zterm.close_session"),
    ("close_session", "zterm.close_session"),
    ("zterm.hub_upload", "zterm.hub_upload"),
    ("hub_upload", "zterm.hub_upload"),
    ("zterm.deliver", "zterm.hub_upload"),
    ("deliver", "zterm.hub_upload"),
    ("zterm.hub_download", "zterm.hub_download"),
    ("hub_download", "zterm.hub_download"),
    ("zterm.hub_pull", "zterm.hub_download"),
    ("hub_pull", "zterm.hub_download"),
];

// @table:protocols id=mini_config.local_exec_query_ops direction=req_in protocol=local_exec_query
pub const LOCAL_EXEC_QUERY_OP_TABLE: &[(&str, &str)] = &[
    ("status", "exec.query"),
    ("list", "exec.query"),
    ("jobs", "exec.query"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwarmRoleClass {
    Verifier,
    Worker,
    Lead,
}

// @table:decisions id=mini_config.swarm_role_class object=SwarmRoleClass
pub const SWARM_ROLE_CLASS_TABLE: &[(&str, SwarmRoleClass)] = &[
    ("reviewer", SwarmRoleClass::Verifier),
    ("verifier", SwarmRoleClass::Verifier),
    ("worker", SwarmRoleClass::Worker),
    ("explicit", SwarmRoleClass::Lead),
    ("implicit", SwarmRoleClass::Lead),
];

// @table:decisions id=mini_config.user_reply_tool object=UserReplyTool
pub const USER_REPLY_TOOL_TABLE: &[(&str, bool)] = &[
    ("user.reply", false),
    ("user.present", true),
];

// @table:decisions id=mini_config.retention_terminal_status object=RetentionTerminalStatus
pub const RETENTION_TERMINAL_STATUS_TABLE: &[(&str, bool)] = &[
    ("succeeded", true),
    ("stopped", true),
    ("failed", true),
    ("created", false),
    ("queued", false),
    ("running", false),
    ("waiting", false),
    ("blocked", false),
    ("ready_for_review", false),
];

// @table:decisions id=mini_config.retention_journal_kind object=RetentionJournalKind
pub const RETENTION_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("task.closed", true),
    ("task.stopped", true),
    ("task.failed", true),
    ("task.completed", true),
    ("task.archived", true),
    ("task.created", false),
    ("task.queued", false),
    ("task.started", false),
    ("task.running", false),
    ("task.waiting", false),
    ("task.reopened", false),
    ("task.resumed", false),
];

/// Declarative authorization policy row for every guard name referenced by
/// `RESOURCE_OP_DISPATCH_TABLE` and `RESOURCE_QUERY_DISPATCH_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchGuardPolicyRow {
    pub guard: &'static str,
    pub requires_human_ui: bool,
    pub requires_confirmed: bool,
    pub requires_tech_master_or_human: bool,
    pub requires_human_or_ceo: bool,
    pub requires_human_or_sentinel: bool,
}

const fn guard_row(
    guard: &'static str,
    requires_human_ui: bool,
    requires_confirmed: bool,
    requires_tech_master_or_human: bool,
    requires_human_or_ceo: bool,
    requires_human_or_sentinel: bool,
) -> DispatchGuardPolicyRow {
    DispatchGuardPolicyRow {
        guard,
        requires_human_ui,
        requires_confirmed,
        requires_tech_master_or_human,
        requires_human_or_ceo,
        requires_human_or_sentinel,
    }
}

// @table:decisions id=mini_config.dispatch_guard_policy object=DispatchGuardPolicyRow
pub const DISPATCH_GUARD_POLICY_TABLE: &[DispatchGuardPolicyRow] = &[
    guard_row("agent_scoped", false, false, false, false, false),
    guard_row("archived_task_only", false, false, false, false, false),
    guard_row("configured_channel_only", false, false, false, false, false),
    guard_row("design_approved", false, false, false, false, false),
    guard_row("design_exists", false, false, false, false, false),
    guard_row("global_patrol_singleton", false, false, false, false, false),
    guard_row("host_safety_guard", false, false, false, false, false),
    guard_row("human_confirmed", true, true, false, false, false),
    guard_row("human_only", true, false, false, false, false),
    guard_row("human_or_approver", false, false, false, false, false),
    guard_row("human_or_ceo", false, false, false, true, false),
    guard_row("human_or_sentinel", false, false, false, false, true),
    guard_row("human_or_tech_master", false, false, true, false, false),
    guard_row("human_ui_only", true, false, false, false, false),
    guard_row("live_task_only", false, false, false, false, false),
    guard_row("lkg_available", false, false, false, false, false),
    guard_row("non_blocking_ticket_fsm", false, false, false, false, false),
    guard_row("non_main_session", false, false, false, false, false),
    guard_row("owner_or_human", false, false, false, false, false),
    guard_row("project_scoped", false, false, false, false, false),
    guard_row("provider_configured", false, false, false, false, false),
    guard_row("readonly_fs_browse", false, false, false, false, false),
    guard_row("readonly_inspect", false, false, false, false, false),
    guard_row("readonly_query", false, false, false, false, false),
    guard_row("readonly_review", false, false, false, false, false),
    guard_row("redacted_vault_readonly", false, false, false, false, false),
    guard_row("rehearsal_receipt_passed", true, false, false, false, false),
    guard_row("resumable_task_only", false, false, false, false, false),
    guard_row("task_exists", false, false, false, false, false),
    guard_row("tech_master_or_human", false, false, true, false, false),
    guard_row("terminal_task_only", false, false, false, false, false),
    guard_row("user_facing_session", false, false, false, false, false),
    guard_row("workspace_doc_scope", false, false, false, false, false),
];

/// Look up a `journal.jsonl` event projection rule uniquely via `appsdk_table_engine::find_rule`.
pub fn lookup_task_journal_event(kind: &str) -> Result<Option<&'static TaskJournalEventRule>, &'static str> {
    appsdk_table_engine::find_rule(TASK_JOURNAL_EVENT_TABLE, |row| row.kind == kind)
}

/// Shared key lookup helper over static `(&str, T)` rule tables (exact or ASCII case-insensitive).
pub fn lookup_kv_rule<T: Copy>(table: &[(&str, T)], raw: &str, ignore_case: bool) -> Option<T> {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(table, |(k, _)| {
        if ignore_case {
            k.eq_ignore_ascii_case(trimmed)
        } else {
            *k == trimmed
        }
    })
    .ok()
    .flatten()
    .map(|(_, v)| *v)
}

/// Look up a `POST /api/op/{resource}/{id}` dispatch rule uniquely via `appsdk_table_engine::find_rule`.
pub fn lookup_resource_op(op: &str) -> Result<Option<&'static ResourceOpSpec>, &'static str> {
    appsdk_table_engine::find_rule(RESOURCE_OP_DISPATCH_TABLE, |row| row.op == op)
}

/// Look up a `GET /api/query/{resource}/{view}` dispatch rule uniquely via `appsdk_table_engine::find_rule`.
pub fn lookup_resource_query(route: &str) -> Result<Option<&'static ResourceQuerySpec>, &'static str> {
    appsdk_table_engine::find_rule(RESOURCE_QUERY_DISPATCH_TABLE, |row| row.route == route)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_tables_have_unique_keys_and_full_145_op_parity() {
        for row in TASK_JOURNAL_EVENT_TABLE {
            assert!(lookup_task_journal_event(row.kind).expect("unique kind").is_some());
        }
        assert_eq!(RESOURCE_OP_DISPATCH_TABLE.len(), 153);
        for row in RESOURCE_OP_DISPATCH_TABLE {
            assert!(lookup_resource_op(row.op).expect("unique op").is_some());
        }
        for restored in [
            "ticket.triage",
            "ticket.update",
            "ticket.resolve",
            "ticket.reject",
            "ticket.audit",
            "bug.dispatch_ticket",
            "project.swarm_post",
            "agent.add_board",
            "agent.add_ticket",
        ] {
            assert!(
                lookup_resource_op(restored).expect("unique restored op").is_some(),
                "expected restored op `{restored}`"
            );
        }
        assert_eq!(RESOURCE_QUERY_DISPATCH_TABLE.len(), 44);
        for row in RESOURCE_QUERY_DISPATCH_TABLE {
            assert!(lookup_resource_query(row.route).expect("unique query").is_some());
        }
        assert_eq!(HTTP_ROUTE_MANIFEST.len(), 118);
        assert!(HTTP_ROUTE_MANIFEST
            .iter()
            .any(|r| r.path == "/api/projects/{project_id}/swarm-board"));
    }
}
