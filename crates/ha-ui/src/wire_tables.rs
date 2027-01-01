//! Table-mediated wire protocol codecs and discriminators for `ha-ui`
//! (`chips/*`, `live_sync/*`, `ops/*`, `provider_editor`, `provider_routing`, `store`, `wasm_abi`).

use ha_types::TaskStatus;

fn match_key(table: &[(&'static str, bool)], key: &str, msg: &'static str) -> bool {
    appsdk_table_engine::find_rule(table, |r| r.0 == key)
        .expect(msg)
        .is_some_and(|r| r.1)
}

fn match_str<'a, T: Copy>(
    table: &'a [(&'static str, T)],
    key: &str,
    msg: &'static str,
) -> Option<T> {
    appsdk_table_engine::find_rule(table, |r| r.0 == key)
        .expect(msg)
        .map(|r| r.1)
}

// @table:protocols id=ha_ui.auto_recoverable_error_class object=AutoRecoverableErrorClass module=wire_tables direction=inbound protocol=ui-auto-recoverable-error-class
pub const AUTO_RECOVERABLE_ERROR_CLASS_TABLE: &[(&str, bool)] = &[
    ("recoverable_infra", true),
    ("recoverable_with_provider_switch", true),
];

pub fn is_auto_recoverable_error_class(raw: &str) -> bool {
    match_key(
        AUTO_RECOVERABLE_ERROR_CLASS_TABLE,
        raw,
        "AUTO_RECOVERABLE_ERROR_CLASS_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginFiberStatusWire {
    Active,
    Failed,
}

// @table:protocols id=ha_ui.plugin_fiber_status_wire object=PluginFiberStatusWire module=wire_tables direction=inbound protocol=ui-plugin-fiber-status-wire
pub const PLUGIN_FIBER_STATUS_WIRE_TABLE: &[(&str, PluginFiberStatusWire)] = &[
    ("active", PluginFiberStatusWire::Active),
    ("failed", PluginFiberStatusWire::Failed),
];

fn parse_plugin_fiber_status_wire(raw: &str) -> Option<PluginFiberStatusWire> {
    appsdk_table_engine::find_rule(PLUGIN_FIBER_STATUS_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(raw)
    })
    .expect("PLUGIN_FIBER_STATUS_WIRE_TABLE unique")
    .map(|r| r.1)
}

pub fn is_plugin_fiber_active_status(raw: &str) -> bool {
    parse_plugin_fiber_status_wire(raw) == Some(PluginFiberStatusWire::Active)
}

pub fn is_plugin_fiber_failed_status(raw: &str) -> bool {
    parse_plugin_fiber_status_wire(raw) == Some(PluginFiberStatusWire::Failed)
}

// @table:protocols id=ha_ui.android_local_only_settings_tab object=AndroidLocalOnlySettingsTab module=wire_tables direction=inbound protocol=ui-android-local-only-settings-tab
pub const ANDROID_LOCAL_ONLY_SETTINGS_TAB_TABLE: &[(&str, bool)] = &[
    ("sandbox", true),
    ("storage", true),
    ("vscreen", true),
    ("mobile", true),
    ("background", true),
];

pub fn is_android_local_only_settings_tab(tab: &str) -> bool {
    match_key(
        ANDROID_LOCAL_ONLY_SETTINGS_TAB_TABLE,
        tab,
        "ANDROID_LOCAL_ONLY_SETTINGS_TAB_TABLE unique",
    )
}

// @table:protocols id=ha_ui.coord_swarm_board_note_kind object=CoordSwarmBoardNoteKind module=wire_tables direction=inbound protocol=ui-coord-swarm-board-note-kind
pub const COORD_SWARM_BOARD_NOTE_KIND_TABLE: &[(&str, bool)] = &[
    ("blocker", true),
    ("handoff", true),
    ("question", true),
    ("brief", true),
];

pub fn is_coord_swarm_board_note_kind(kind: &str) -> bool {
    match_key(
        COORD_SWARM_BOARD_NOTE_KIND_TABLE,
        kind,
        "COORD_SWARM_BOARD_NOTE_KIND_TABLE unique",
    )
}

// @table:protocols id=ha_ui.simple_passthrough_task_op object=SimplePassthroughTaskOp module=wire_tables direction=inbound protocol=ui-simple-passthrough-task-op
pub const SIMPLE_PASSTHROUGH_TASK_OP_TABLE: &[(&str, bool)] = &[
    ("resume", true),
    ("reopen", true),
    ("archive", true),
    ("unarchive", true),
    ("remove", true),
    ("audit", true),
    ("approval_audit", true),
];

pub fn is_simple_passthrough_task_op(op: &str) -> bool {
    match_key(
        SIMPLE_PASSTHROUGH_TASK_OP_TABLE,
        op,
        "SIMPLE_PASSTHROUGH_TASK_OP_TABLE unique",
    )
}

// @table:protocols id=ha_ui.approval_decision_task_op object=ApprovalDecisionTaskOp module=wire_tables direction=inbound protocol=ui-approval-decision-task-op
pub const APPROVAL_DECISION_TASK_OP_TABLE: &[(&str, bool)] = &[
    ("approve", true),
    ("reject", true),
];

pub fn is_approval_decision_task_op(op: &str) -> bool {
    match_key(
        APPROVAL_DECISION_TASK_OP_TABLE,
        op,
        "APPROVAL_DECISION_TASK_OP_TABLE unique",
    )
}

// @table:protocols id=ha_ui.android_browser_op_tag object=AndroidBrowserOpTag module=wire_tables direction=inbound protocol=ui-android-browser-op-tag
pub const ANDROID_BROWSER_OP_TAG_TABLE: &[(&str, bool)] = &[
    ("op:android_browser.search", true),
    ("op:android_browser.op", true),
];

pub fn is_android_browser_op_tag(tag: &str) -> bool {
    match_key(
        ANDROID_BROWSER_OP_TAG_TABLE,
        tag,
        "ANDROID_BROWSER_OP_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.node_or_storage_mutation_op_tag object=NodeOrStorageMutationOpTag module=wire_tables direction=inbound protocol=ui-node-or-storage-mutation-op-tag
pub const NODE_OR_STORAGE_MUTATION_OP_TAG_TABLE: &[(&str, bool)] = &[
    ("op:cluster.designate_ceo", true),
    ("op:node.update_override", true),
    ("op:node.register_manual", true),
    ("op:node.archive", true),
    ("op:storage.set_default", true),
    ("op:storage.probe_node", true),
];

pub fn is_node_or_storage_mutation_op_tag(tag: &str) -> bool {
    match_key(
        NODE_OR_STORAGE_MUTATION_OP_TAG_TABLE,
        tag,
        "NODE_OR_STORAGE_MUTATION_OP_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.runtime_tasks_hydration_tag object=RuntimeTasksHydrationTag module=wire_tables direction=inbound protocol=ui-runtime-tasks-hydration-tag
pub const RUNTIME_TASKS_HYDRATION_TAG_TABLE: &[(&str, bool)] = &[
    ("state_snapshot", true),
    ("runtime_status", true),
    ("snapshot", true),
    ("tasks", true),
];

pub fn is_runtime_tasks_hydration_tag(tag: &str) -> bool {
    match_key(
        RUNTIME_TASKS_HYDRATION_TAG_TABLE,
        tag,
        "RUNTIME_TASKS_HYDRATION_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.browser_control_mutation_tag object=BrowserControlMutationTag module=wire_tables direction=inbound protocol=ui-browser-control-mutation-tag
pub const BROWSER_CONTROL_MUTATION_TAG_TABLE: &[(&str, bool)] = &[
    ("browser_op", true),
    ("browser_takeover", true),
    ("browser_input", true),
];

pub fn is_browser_control_mutation_tag(tag: &str) -> bool {
    match_key(
        BROWSER_CONTROL_MUTATION_TAG_TABLE,
        tag,
        "BROWSER_CONTROL_MUTATION_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.daemon_restart_op_tag object=DaemonRestartOpTag module=wire_tables direction=inbound protocol=ui-daemon-restart-op-tag
pub const DAEMON_RESTART_OP_TAG_TABLE: &[(&str, bool)] = &[
    ("op:daemon.apply_update_restart", true),
    ("op:daemon.restart", true),
];

pub fn is_daemon_restart_op_tag(tag: &str) -> bool {
    match_key(
        DAEMON_RESTART_OP_TAG_TABLE,
        tag,
        "DAEMON_RESTART_OP_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.swarm_board_note_or_progress_kind object=SwarmBoardNoteOrProgressKind module=wire_tables direction=inbound protocol=ui-swarm-board-note-or-progress-kind
pub const SWARM_BOARD_NOTE_OR_PROGRESS_KIND_TABLE: &[(&str, bool)] = &[
    ("note", true),
    ("progress", true),
];

pub fn is_swarm_board_note_or_progress_kind(kind: &str) -> bool {
    match_key(
        SWARM_BOARD_NOTE_OR_PROGRESS_KIND_TABLE,
        kind,
        "SWARM_BOARD_NOTE_OR_PROGRESS_KIND_TABLE unique",
    )
}

// @table:protocols id=ha_ui.terminal_intake_stage_wire object=TerminalIntakeStageWire module=wire_tables direction=inbound protocol=ui-terminal-intake-stage-wire
pub const TERMINAL_INTAKE_STAGE_WIRE_TABLE: &[(&str, bool)] = &[
    ("completed", true),
    ("failed", true),
    ("stopped", true),
];

pub fn is_terminal_intake_stage_wire(stage: &str) -> bool {
    match_key(
        TERMINAL_INTAKE_STAGE_WIRE_TABLE,
        stage,
        "TERMINAL_INTAKE_STAGE_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.active_or_terminal_intake_refresh_stage object=IntakeRefreshStageWire module=wire_tables direction=inbound protocol=ui-intake-refresh-stage-wire
pub const INTAKE_REFRESH_STAGE_WIRE_TABLE: &[(&str, bool)] = &[
    ("dispatching", true),
    ("executing", true),
    ("queued", true),
    ("completed", true),
    ("failed", true),
    ("stopped", true),
];

pub fn is_active_or_terminal_intake_refresh_stage(stage: &str) -> bool {
    match_key(
        INTAKE_REFRESH_STAGE_WIRE_TABLE,
        stage,
        "INTAKE_REFRESH_STAGE_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.lifecycle_refresh_task_sse_kind object=LifecycleRefreshTaskSseKind module=wire_tables direction=inbound protocol=ui-lifecycle-refresh-task-sse-kind
pub const LIFECYCLE_REFRESH_TASK_SSE_KIND_TABLE: &[(&str, bool)] = &[
    ("task.created", true),
    ("task.started", true),
    ("task.stopped", true),
    ("task.succeeded", true),
    ("task.failed", true),
    ("task.completed", true),
    ("task.waiting", true),
];

pub fn is_lifecycle_refresh_task_sse_kind(kind: &str) -> bool {
    match_key(
        LIFECYCLE_REFRESH_TASK_SSE_KIND_TABLE,
        kind,
        "LIFECYCLE_REFRESH_TASK_SSE_KIND_TABLE unique",
    )
}

// @table:protocols id=ha_ui.waiting_or_escalation_sse_kind object=WaitingOrEscalationSseKind module=wire_tables direction=inbound protocol=ui-waiting-or-escalation-sse-kind
pub const WAITING_OR_ESCALATION_SSE_KIND_TABLE: &[(&str, bool)] = &[
    ("task.waiting", true),
    ("task.blocked", true),
    ("task.escalation", true),
];

pub fn is_waiting_or_escalation_sse_kind(kind: &str) -> bool {
    match_key(
        WAITING_OR_ESCALATION_SSE_KIND_TABLE,
        kind,
        "WAITING_OR_ESCALATION_SSE_KIND_TABLE unique",
    )
}

// @table:protocols id=ha_ui.global_search_kind_wire object=GlobalSearchKindWire module=wire_tables direction=inbound protocol=ui-global-search-kind-wire
pub const GLOBAL_SEARCH_KIND_WIRE_TABLE: &[(&str, &str)] = &[
    ("active", "active"),
    ("history", "history"),
    ("archived", "history"),
];

pub fn normalize_global_search_kind_wire(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(GLOBAL_SEARCH_KIND_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("GLOBAL_SEARCH_KIND_WIRE_TABLE unique")
    .map(|r| r.1)
    .unwrap_or("all")
}

// @table:protocols id=ha_ui.usage_stats_range_wire object=UsageStatsRangeWire module=wire_tables direction=inbound protocol=ui-usage-stats-range-wire
pub const USAGE_STATS_RANGE_WIRE_TABLE: &[(&str, &str)] = &[
    ("last_week", "last_week"),
    ("7d", "last_week"),
    ("cycle", "cycle"),
    ("30d", "cycle"),
    ("history", "history"),
    ("all", "history"),
];

pub fn normalize_usage_stats_range_wire(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(USAGE_STATS_RANGE_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("USAGE_STATS_RANGE_WIRE_TABLE unique")
    .map(|r| r.1)
    .unwrap_or("today")
}

// @table:protocols id=ha_ui.non_today_stats_range_wire object=NonTodayStatsRangeWire module=wire_tables direction=inbound protocol=ui-non-today-stats-range-wire
pub const NON_TODAY_STATS_RANGE_WIRE_TABLE: &[(&str, bool)] = &[
    ("last_week", true),
    ("cycle", true),
    ("history", true),
];

pub fn is_non_today_stats_range(raw: &str) -> bool {
    match_key(
        NON_TODAY_STATS_RANGE_WIRE_TABLE,
        raw,
        "NON_TODAY_STATS_RANGE_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.runtime_overview_panel_tab object=RuntimeOverviewPanelTab module=wire_tables direction=inbound protocol=ui-runtime-overview-panel-tab
pub const RUNTIME_OVERVIEW_PANEL_TAB_TABLE: &[(&str, bool)] = &[
    ("board", true),
    ("graph", true),
    ("overview", true),
];

pub fn is_runtime_overview_panel_tab(tab: &str) -> bool {
    match_key(
        RUNTIME_OVERVIEW_PANEL_TAB_TABLE,
        tab,
        "RUNTIME_OVERVIEW_PANEL_TAB_TABLE unique",
    )
}

// @table:protocols id=ha_ui.agent_collab_panel_tab object=AgentCollabPanelTab module=wire_tables direction=inbound protocol=ui-agent-collab-panel-tab
pub const AGENT_COLLAB_PANEL_TAB_TABLE: &[(&str, bool)] = &[
    ("tickets", true),
    ("inbox", true),
    ("members", true),
];

pub fn is_agent_collab_panel_tab(tab: &str) -> bool {
    match_key(
        AGENT_COLLAB_PANEL_TAB_TABLE,
        tab,
        "AGENT_COLLAB_PANEL_TAB_TABLE unique",
    )
}

// @table:protocols id=ha_ui.chat_queue_mutation_op object=ChatQueueMutationOp module=wire_tables direction=inbound protocol=ui-chat-queue-mutation-op
pub const CHAT_QUEUE_MUTATION_OP_TABLE: &[(&str, bool)] = &[
    ("steer", true),
    ("delete", true),
    ("edit", true),
];

pub fn is_chat_queue_mutation_op(op: &str) -> bool {
    match_key(
        CHAT_QUEUE_MUTATION_OP_TABLE,
        op,
        "CHAT_QUEUE_MUTATION_OP_TABLE unique",
    )
}

// @table:protocols id=ha_ui.design_guidance_op object=DesignGuidanceOp module=wire_tables direction=inbound protocol=ui-design-guidance-op
pub const DESIGN_GUIDANCE_OP_TABLE: &[(&str, bool)] = &[
    ("continue", true),
    ("interject", true),
];

pub fn is_design_guidance_op(op: &str) -> bool {
    match_key(
        DESIGN_GUIDANCE_OP_TABLE,
        op,
        "DESIGN_GUIDANCE_OP_TABLE unique",
    )
}

// @table:protocols id=ha_ui.design_lifecycle_op object=DesignLifecycleOp module=wire_tables direction=inbound protocol=ui-design-lifecycle-op
pub const DESIGN_LIFECYCLE_OP_TABLE: &[(&str, bool)] = &[
    ("stop", true),
    ("finalize", true),
    ("delete", true),
];

pub fn is_design_lifecycle_op(op: &str) -> bool {
    match_key(
        DESIGN_LIFECYCLE_OP_TABLE,
        op,
        "DESIGN_LIFECYCLE_OP_TABLE unique",
    )
}

// @table:protocols id=ha_ui.provider_oauth_op object=ProviderOauthOp module=wire_tables direction=inbound protocol=ui-provider-oauth-op
pub const PROVIDER_OAUTH_OP_TABLE: &[(&str, bool)] = &[
    ("oauth_start", true),
    ("oauth_import_local", true),
    ("oauth_disconnect", true),
];

pub fn is_provider_oauth_op(op: &str) -> bool {
    match_key(
        PROVIDER_OAUTH_OP_TABLE,
        op,
        "PROVIDER_OAUTH_OP_TABLE unique",
    )
}

// @table:protocols id=ha_ui.bool_flag_wire object=BoolFlagWire module=wire_tables direction=inbound protocol=ui-bool-flag-wire
pub const BOOL_FLAG_WIRE_TABLE: &[(&str, bool)] = &[
    ("true", true),
    ("1", true),
    ("false", false),
    ("0", false),
];

pub fn parse_bool_flag_wire(raw: &str) -> Option<bool> {
    match_str(BOOL_FLAG_WIRE_TABLE, raw.trim(), "BOOL_FLAG_WIRE_TABLE unique")
}

// @table:protocols id=ha_ui.android_global_nav_op object=AndroidGlobalNavOp module=wire_tables direction=inbound protocol=ui-android-global-nav-op
pub const ANDROID_GLOBAL_NAV_OP_TABLE: &[(&str, bool)] = &[
    ("back", true),
    ("home", true),
    ("recents", true),
];

pub fn is_android_global_nav_op(op: &str) -> bool {
    match_key(
        ANDROID_GLOBAL_NAV_OP_TABLE,
        op,
        "ANDROID_GLOBAL_NAV_OP_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZTermAuthModeWire {
    StandaloneRelay,
    LocalDaemon,
    LoggedOut,
}

// @table:protocols id=ha_ui.zterm_auth_mode_wire object=ZTermAuthModeWire module=wire_tables direction=inbound protocol=ui-zterm-auth-mode-wire
pub const ZTERM_AUTH_MODE_WIRE_TABLE: &[(&str, ZTermAuthModeWire)] = &[
    ("standalone_relay", ZTermAuthModeWire::StandaloneRelay),
    ("standalonerelay", ZTermAuthModeWire::StandaloneRelay),
    ("relay", ZTermAuthModeWire::StandaloneRelay),
    ("daemon", ZTermAuthModeWire::LocalDaemon),
    ("local_daemon", ZTermAuthModeWire::LocalDaemon),
    ("localdaemon", ZTermAuthModeWire::LocalDaemon),
    ("logged_out", ZTermAuthModeWire::LoggedOut),
    ("loggedout", ZTermAuthModeWire::LoggedOut),
    ("none", ZTermAuthModeWire::LoggedOut),
];

pub fn parse_zterm_auth_mode_wire(mode_lc: &str) -> Option<ZTermAuthModeWire> {
    match_str(
        ZTERM_AUTH_MODE_WIRE_TABLE,
        mode_lc,
        "ZTERM_AUTH_MODE_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.spare_unattended_security_mode_wire object=SpareUnattendedSecurityMode module=wire_tables direction=inbound protocol=ui-spare-unattended-security-mode-wire
pub const SPARE_UNATTENDED_SECURITY_MODE_WIRE_TABLE: &[(&str, bool)] = &[
    ("spare_unattended", true),
    ("spareunattended", true),
    ("unattended", true),
];

pub fn is_spare_unattended_security_mode_wire(lc: &str) -> bool {
    match_key(
        SPARE_UNATTENDED_SECURITY_MODE_WIRE_TABLE,
        lc,
        "SPARE_UNATTENDED_SECURITY_MODE_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.vscreen_blocking_policy_decision object=VscreenBlockingPolicyDecision module=wire_tables direction=inbound protocol=ui-vscreen-blocking-policy-decision
pub const VSCREEN_BLOCKING_POLICY_DECISION_TABLE: &[(&str, bool)] = &[
    ("deny", true),
    ("pause_hitl", true),
    ("pause_notify", true),
];

pub fn is_vscreen_blocking_policy_decision(decision: &str) -> bool {
    match_key(
        VSCREEN_BLOCKING_POLICY_DECISION_TABLE,
        decision,
        "VSCREEN_BLOCKING_POLICY_DECISION_TABLE unique",
    )
}

// @table:protocols id=ha_ui.vscreen_lifecycle_op_tag object=VscreenLifecycleOpTag module=wire_tables direction=inbound protocol=ui-vscreen-lifecycle-op-tag
pub const VSCREEN_LIFECYCLE_OP_TAG_TABLE: &[(&str, bool)] = &[
    ("op:vscreen.create", true),
    ("op:vscreen.destroy", true),
];

pub fn is_vscreen_lifecycle_op_tag(tag: &str) -> bool {
    match_key(
        VSCREEN_LIFECYCLE_OP_TAG_TABLE,
        tag,
        "VSCREEN_LIFECYCLE_OP_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.abnormal_patrol_event_outcome object=AbnormalPatrolEventOutcome module=wire_tables direction=inbound protocol=ui-abnormal-patrol-event-outcome
pub const ABNORMAL_PATROL_EVENT_OUTCOME_TABLE: &[(&str, bool)] = &[
    ("failed", true),
    ("error", true),
    ("alert", true),
    ("abnormal", true),
];

pub fn is_abnormal_patrol_event_outcome(outcome: &str) -> bool {
    match_key(
        ABNORMAL_PATROL_EVENT_OUTCOME_TABLE,
        outcome,
        "ABNORMAL_PATROL_EVENT_OUTCOME_TABLE unique",
    )
}

// @table:protocols id=ha_ui.settled_chat_send_decision_kind object=SettledChatSendDecisionKind module=wire_tables direction=inbound protocol=ui-settled-chat-send-decision-kind
pub const SETTLED_CHAT_SEND_DECISION_KIND_TABLE: &[(&str, bool)] = &[
    ("answer", true),
    ("queued", true),
];

pub fn is_settled_chat_send_decision_kind(kind: &str) -> bool {
    match_key(
        SETTLED_CHAT_SEND_DECISION_KIND_TABLE,
        kind,
        "SETTLED_CHAT_SEND_DECISION_KIND_TABLE unique",
    )
}

// @table:protocols id=ha_ui.context_layer_scope_wire object=ContextLayerScope module=wire_tables direction=inbound protocol=ui-context-layer-scope-wire
pub const CONTEXT_LAYER_SCOPE_WIRE_TABLE: &[(&str, (&str, &str))] = &[
    ("system", ("lifetime", "PREFIX")),
    ("tools", ("lifetime", "PREFIX")),
    ("persona", ("lifetime", "PREFIX")),
    ("directive", ("task", "TASK")),
    ("memory", ("task", "TASK")),
    ("checkpoints", ("history", "HISTORY")),
    ("pointer", ("history", "HISTORY")),
    ("live", ("turn", "TURN")),
];

pub fn lookup_context_layer_scope(role: &str) -> (&'static str, &'static str) {
    match_str(
        CONTEXT_LAYER_SCOPE_WIRE_TABLE,
        role,
        "CONTEXT_LAYER_SCOPE_WIRE_TABLE unique",
    )
    .unwrap_or(("other", "OTHER"))
}

// @table:protocols id=ha_ui.context_group_meta_wire object=ContextGroupMeta module=wire_tables direction=inbound protocol=ui-context-group-meta-wire
pub const CONTEXT_GROUP_META_WIRE_TABLE: &[(&str, (&str, &str, &str))] = &[
    (
        "lifetime",
        (
            "PREFIX",
            "会话固定前缀",
            "会话期间固定 · 跨请求复用 / Prompt Cache 前缀",
        ),
    ),
    (
        "task",
        (
            "TASK",
            "任务上下文",
            "任务生命周期内稳定，任务变更时更新",
        ),
    ),
    (
        "history",
        (
            "HISTORY",
            "持久化历史",
            "append-only Checkpoints 与尾部指针",
        ),
    ),
    (
        "turn",
        (
            "TURN",
            "当前轮动态",
            "每轮请求重建，不属于固定缓存前缀",
        ),
    ),
];

pub fn lookup_context_group_meta(key: &str) -> (&'static str, &'static str, &'static str) {
    match_str(
        CONTEXT_GROUP_META_WIRE_TABLE,
        key,
        "CONTEXT_GROUP_META_WIRE_TABLE unique",
    )
    .unwrap_or(("OTHER", "其他分层", ""))
}

// @table:protocols id=ha_ui.context_message_role_meta object=ContextMessageRoleMeta module=wire_tables direction=inbound protocol=ui-context-message-role-meta
pub const CONTEXT_MESSAGE_ROLE_META_TABLE: &[(&str, (&str, &str))] = &[
    ("system", ("系统", "ctx-role-system")),
    ("user", ("用户", "ctx-role-user")),
    ("assistant", ("助手", "ctx-role-assistant")),
    ("tool", ("工具", "ctx-role-tool")),
];

pub fn lookup_context_message_role_meta(role: &str) -> (&'static str, &'static str) {
    appsdk_table_engine::find_rule(CONTEXT_MESSAGE_ROLE_META_TABLE, |r| {
        r.0.eq_ignore_ascii_case(role)
    })
    .expect("CONTEXT_MESSAGE_ROLE_META_TABLE unique")
    .map(|r| r.1)
    .unwrap_or(("其他", "ctx-role-msg"))
}

// @table:protocols id=ha_ui.localhost_authority_host object=LocalhostAuthorityHost module=wire_tables direction=inbound protocol=ui-localhost-authority-host
pub const LOCALHOST_AUTHORITY_HOST_TABLE: &[(&str, bool)] = &[
    ("127.0.0.1", true),
    ("localhost", true),
    ("::1", true),
];

pub fn is_localhost_authority_host(host: &str) -> bool {
    match_key(
        LOCALHOST_AUTHORITY_HOST_TABLE,
        host,
        "LOCALHOST_AUTHORITY_HOST_TABLE unique",
    )
}

// @table:protocols id=ha_ui.bridge_status_http_tag object=UiBridgeStatusHttpTag module=wire_tables direction=inbound protocol=ui-bridge-status-http-tag
pub const UI_BRIDGE_STATUS_HTTP_TAG_TABLE: &[(&str, bool)] = &[
    ("a11y_status", true),
    ("android_browser_status", true),
    ("ui_state", true),
    ("op:runtime.save_ui_state", true),
];

pub fn is_ui_bridge_status_http_tag(tag: &str) -> bool {
    match_key(
        UI_BRIDGE_STATUS_HTTP_TAG_TABLE,
        tag,
        "UI_BRIDGE_STATUS_HTTP_TAG_TABLE unique",
    )
}

// @table:protocols id=ha_ui.global_agent_exact_role_key object=GlobalAgentExactRoleKey module=wire_tables direction=inbound protocol=ui-global-agent-exact-role-key
pub const GLOBAL_AGENT_EXACT_ROLE_KEY_TABLE: &[(&str, &str)] = &[
    ("global:patrol", "patrol"),
    ("global:memory", "memory"),
    ("global:ceo", "ceo"),
];

pub fn lookup_global_agent_exact_role_key(ak: &str) -> Option<&'static str> {
    match_str(
        GLOBAL_AGENT_EXACT_ROLE_KEY_TABLE,
        ak,
        "GLOBAL_AGENT_EXACT_ROLE_KEY_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerStatusBucket {
    Running,
    Blocked,
    Queued,
    Waiting,
}

// @table:protocols id=ha_ui.worker_status_bucket_wire object=WorkerStatusBucket module=wire_tables direction=inbound protocol=ui-worker-status-bucket-wire
pub const WORKER_STATUS_BUCKET_WIRE_TABLE: &[(&str, WorkerStatusBucket)] = &[
    ("running", WorkerStatusBucket::Running),
    ("blocked", WorkerStatusBucket::Blocked),
    ("queued", WorkerStatusBucket::Queued),
];

pub fn classify_worker_status_bucket(st_key: &str) -> WorkerStatusBucket {
    match_str(
        WORKER_STATUS_BUCKET_WIRE_TABLE,
        st_key,
        "WORKER_STATUS_BUCKET_WIRE_TABLE unique",
    )
    .unwrap_or(WorkerStatusBucket::Waiting)
}

// @table:protocols id=ha_ui.truthy_toggle_wire object=TruthyToggleWire module=wire_tables direction=inbound protocol=ui-truthy-toggle-wire
pub const TRUTHY_TOGGLE_WIRE_TABLE: &[(&str, bool)] = &[
    ("true", true),
    ("1", true),
    ("on", true),
];

pub fn is_truthy_toggle_wire(raw: &str) -> bool {
    match_key(
        TRUTHY_TOGGLE_WIRE_TABLE,
        raw.trim(),
        "TRUTHY_TOGGLE_WIRE_TABLE unique",
    )
}

// @table:decisions id=ha_ui.built_in_role_effort object=BuiltInRoleEffort module=wire_tables
pub const BUILT_IN_ROLE_EFFORT_TABLE: &[(&str, &str)] = &[
    ("explicit", "high"),
    ("implicit", "high"),
    ("ceo", "high"),
    ("tech_master", "high"),
    ("planner", "high"),
    ("worker", "medium"),
    ("auditor", "medium"),
    ("reviewer", "medium"),
    ("task_review", "medium"),
    ("memory_review", "medium"),
];

pub fn lookup_built_in_role_effort(role_key: &str) -> Option<&'static str> {
    match_str(
        BUILT_IN_ROLE_EFFORT_TABLE,
        role_key,
        "BUILT_IN_ROLE_EFFORT_TABLE unique",
    )
}

// @table:protocols id=ha_ui.inherit_effort_sentinel object=InheritEffortSentinel module=wire_tables direction=inbound protocol=ui-inherit-effort-sentinel
pub const INHERIT_EFFORT_SENTINEL_TABLE: &[(&str, bool)] = &[
    ("default", true),
    ("inherit", true),
];

pub fn is_inherit_effort_sentinel(eff_lower: &str) -> bool {
    match_key(
        INHERIT_EFFORT_SENTINEL_TABLE,
        eff_lower,
        "INHERIT_EFFORT_SENTINEL_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackSentinelKind {
    Disabled,
    Clear,
}

// @table:protocols id=ha_ui.fallback_sentinel_wire object=FallbackSentinelKind module=wire_tables direction=inbound protocol=ui-fallback-sentinel-wire
pub const FALLBACK_SENTINEL_WIRE_TABLE: &[(&str, FallbackSentinelKind)] = &[
    ("disabled", FallbackSentinelKind::Disabled),
    ("none", FallbackSentinelKind::Clear),
    ("", FallbackSentinelKind::Clear),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackInputDirective<'a> {
    Disabled,
    Clear,
    Target(&'a str),
}

pub fn classify_fallback_input_directive(raw: &str) -> FallbackInputDirective<'_> {
    let trimmed = raw.trim();
    match match_str(
        FALLBACK_SENTINEL_WIRE_TABLE,
        trimmed,
        "FALLBACK_SENTINEL_WIRE_TABLE unique",
    ) {
        Some(FallbackSentinelKind::Disabled) => FallbackInputDirective::Disabled,
        Some(FallbackSentinelKind::Clear) => FallbackInputDirective::Clear,
        None => FallbackInputDirective::Target(trimmed),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinProviderRouteScope {
    Ceo,
    Global,
}

// @table:protocols id=ha_ui.provider_route_scope_wire object=BuiltinProviderRouteScope module=wire_tables direction=inbound protocol=ui-provider-route-scope-wire
pub const PROVIDER_ROUTE_SCOPE_WIRE_TABLE: &[(&str, BuiltinProviderRouteScope)] = &[
    ("ceo", BuiltinProviderRouteScope::Ceo),
    ("global", BuiltinProviderRouteScope::Global),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRouteScopeTarget<'a> {
    Ceo,
    Global,
    Project(&'a str),
}

pub fn classify_provider_route_scope(sc: &str) -> ProviderRouteScopeTarget<'_> {
    match match_str(
        PROVIDER_ROUTE_SCOPE_WIRE_TABLE,
        sc,
        "PROVIDER_ROUTE_SCOPE_WIRE_TABLE unique",
    ) {
        Some(BuiltinProviderRouteScope::Ceo) => ProviderRouteScopeTarget::Ceo,
        Some(BuiltinProviderRouteScope::Global) => ProviderRouteScopeTarget::Global,
        None => ProviderRouteScopeTarget::Project(sc),
    }
}

// @table:protocols id=ha_ui.provider_picker_cell_kind object=ProviderPickerCellKind module=wire_tables direction=inbound protocol=ui-provider-picker-cell-kind
pub const PROVIDER_PICKER_CELL_KIND_TABLE: &[(&str, bool)] = &[
    ("model", true),
    ("fallback", true),
];

pub fn is_provider_model_or_fallback_cell_kind(kind: &str) -> bool {
    match_key(
        PROVIDER_PICKER_CELL_KIND_TABLE,
        kind,
        "PROVIDER_PICKER_CELL_KIND_TABLE unique",
    )
}

// @table:protocols id=ha_ui.multi_session_role_segment object=MultiSessionRoleSegment module=wire_tables direction=inbound protocol=ui-multi-session-role-segment
pub const MULTI_SESSION_ROLE_SEGMENT_TABLE: &[(&str, bool)] = &[
    ("explicit", true),
    ("interaction", true),
    ("tech_master", true),
];

pub fn is_multi_session_role_segment_wire(role_seg: &str) -> bool {
    match_key(
        MULTI_SESSION_ROLE_SEGMENT_TABLE,
        role_seg,
        "MULTI_SESSION_ROLE_SEGMENT_TABLE unique",
    )
}

// @table:protocols id=ha_ui.open_panel_tab_alias_wire object=OpenPanelTabAlias module=wire_tables direction=inbound protocol=ui-open-panel-tab-alias-wire
pub const OPEN_PANEL_TAB_ALIAS_WIRE_TABLE: &[(&str, &str)] = &[
    ("", "session"),
    ("session", "session"),
    ("chat", "session"),
    ("dashboard", "board"),
    ("global_dashboard", "board"),
    ("usage", "stats"),
    ("remote_monitor", "nodes"),
    ("nodes", "nodes"),
];

pub fn normalize_open_panel_tab_wire(key_lc: &str) -> Option<&'static str> {
    match_str(
        OPEN_PANEL_TAB_ALIAS_WIRE_TABLE,
        key_lc,
        "OPEN_PANEL_TAB_ALIAS_WIRE_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenPanelRouteKind {
    Session,
    Approvals,
    DrawerPanel,
}

// @table:protocols id=ha_ui.open_panel_route_kind_wire object=OpenPanelRouteKind module=wire_tables direction=inbound protocol=ui-open-panel-route-kind-wire
pub const OPEN_PANEL_ROUTE_KIND_WIRE_TABLE: &[(&str, OpenPanelRouteKind)] = &[
    ("session", OpenPanelRouteKind::Session),
    ("approvals", OpenPanelRouteKind::Approvals),
];

pub fn classify_open_panel_route(norm: &str) -> OpenPanelRouteKind {
    match_str(
        OPEN_PANEL_ROUTE_KIND_WIRE_TABLE,
        norm,
        "OPEN_PANEL_ROUTE_KIND_WIRE_TABLE unique",
    )
    .unwrap_or(OpenPanelRouteKind::DrawerPanel)
}

// @table:protocols id=ha_ui.stats_breakdown_tab_wire object=StatsBreakdownTabWire module=wire_tables direction=inbound protocol=ui-stats-breakdown-tab-wire
pub const STATS_BREAKDOWN_TAB_WIRE_TABLE: &[(&str, &str)] = &[
    ("project", "project"),
    ("role", "role"),
    ("task", "task"),
    ("anomaly", "anomaly"),
];

pub fn normalize_stats_breakdown_tab_wire(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(STATS_BREAKDOWN_TAB_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("STATS_BREAKDOWN_TAB_WIRE_TABLE unique")
    .map(|r| r.1)
    .unwrap_or("model")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSubviewWire {
    Orchestrator,
    Workers,
    Board,
    Interactive,
}

// @table:protocols id=ha_ui.session_subview_wire object=SessionSubviewWire module=wire_tables direction=inbound protocol=ui-session-subview-wire
pub const SESSION_SUBVIEW_WIRE_TABLE: &[(&str, SessionSubviewWire)] = &[
    ("orchestrator", SessionSubviewWire::Board),
    ("workers", SessionSubviewWire::Board),
    ("board", SessionSubviewWire::Board),
];

pub fn parse_session_subview_wire(raw: &str) -> SessionSubviewWire {
    match_str(
        SESSION_SUBVIEW_WIRE_TABLE,
        raw.trim(),
        "SESSION_SUBVIEW_WIRE_TABLE unique",
    )
    .unwrap_or(SessionSubviewWire::Interactive)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardStreamFilterWire {
    All,
    AssignDone,
    MentionsMe,
}

// @table:protocols id=ha_ui.board_stream_filter_wire object=BoardStreamFilterWire module=wire_tables direction=inbound protocol=ui-board-stream-filter-wire
pub const BOARD_STREAM_FILTER_WIRE_TABLE: &[(&str, BoardStreamFilterWire)] = &[
    ("all", BoardStreamFilterWire::All),
    ("assign_done", BoardStreamFilterWire::AssignDone),
    ("coord", BoardStreamFilterWire::AssignDone),
    ("mentions_me", BoardStreamFilterWire::MentionsMe),
];

pub const BOARD_STREAM_FILTER_PILLS: &[(&str, &str, BoardStreamFilterWire)] = &[
    ("all", "全部", BoardStreamFilterWire::All),
    ("assign_done", "委派与交付", BoardStreamFilterWire::AssignDone),
    ("mentions_me", "仅看 @我", BoardStreamFilterWire::MentionsMe),
];

pub fn parse_board_stream_filter_wire(raw: &str) -> BoardStreamFilterWire {
    match_str(
        BOARD_STREAM_FILTER_WIRE_TABLE,
        raw.trim(),
        "BOARD_STREAM_FILTER_WIRE_TABLE unique",
    )
    .unwrap_or(BoardStreamFilterWire::All)
}

// @table:protocols id=ha_ui.subagent_role_alias object=SubagentRole module=wire_tables direction=outbound protocol=ui-subagent-role-alias
pub const SUBAGENT_ROLE_ALIAS_TABLE: &[(ha_types::SubagentRole, &str)] = &[
    (ha_types::SubagentRole::Worker, "worker"),
    (ha_types::SubagentRole::Reviewer, "reviewer"),
    (ha_types::SubagentRole::Auditor, "auditor"),
    (ha_types::SubagentRole::TechMaster, "tech_master"),
];

pub fn subagent_role_alias(role: ha_types::SubagentRole) -> &'static str {
    appsdk_table_engine::find_rule(SUBAGENT_ROLE_ALIAS_TABLE, |r| r.0 == role)
        .expect("SUBAGENT_ROLE_ALIAS_TABLE unique")
        .map(|r| r.1)
        .unwrap_or("worker")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardUiControlOp {
    OpenRoot,
    OpenRootEmbedded,
    Back,
    SelectNode,
    JumpNode,
    ClearNode,
    SetProject,
    SetCommFilter,
}

// @table:protocols id=ha_ui.board_ui_control_op_wire object=BoardUiControlOp module=wire_tables direction=inbound protocol=ui-board-ui-control-op-wire
pub const BOARD_UI_CONTROL_OP_WIRE_TABLE: &[(&str, BoardUiControlOp)] = &[
    ("open_root", BoardUiControlOp::OpenRoot),
    ("open_root_embedded", BoardUiControlOp::OpenRootEmbedded),
    ("back", BoardUiControlOp::Back),
    ("select_node", BoardUiControlOp::SelectNode),
    ("jump_node", BoardUiControlOp::JumpNode),
    ("clear_node", BoardUiControlOp::ClearNode),
    ("set_project", BoardUiControlOp::SetProject),
    ("set_comm_filter", BoardUiControlOp::SetCommFilter),
];

pub fn parse_board_ui_control_op(raw: &str) -> Option<BoardUiControlOp> {
    match_str(
        BOARD_UI_CONTROL_OP_WIRE_TABLE,
        raw.trim(),
        "BOARD_UI_CONTROL_OP_WIRE_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriageDomainWire {
    Approvals,
    Bugs,
    Memory,
}

// @table:protocols id=ha_ui.triage_domain_wire object=TriageDomainWire module=wire_tables direction=inbound protocol=ui-triage-domain-wire
pub const TRIAGE_DOMAIN_WIRE_TABLE: &[(&str, TriageDomainWire)] = &[
    ("approvals", TriageDomainWire::Approvals),
    ("bugs", TriageDomainWire::Bugs),
    ("memory", TriageDomainWire::Memory),
];

pub fn parse_triage_domain_wire(raw: &str) -> Option<TriageDomainWire> {
    match_str(
        TRIAGE_DOMAIN_WIRE_TABLE,
        raw,
        "TRIAGE_DOMAIN_WIRE_TABLE unique",
    )
}

// @table:decisions id=ha_ui.demo_provider_cycle_preset object=DemoProviderCyclePreset module=wire_tables
pub const DEMO_PROVIDER_CYCLE_PRESET_TABLE: &[(&str, (&str, &str, &str))] = &[
    (
        "Codex OAuth",
        ("AGY Antigravity", "claude-opus-4-6", "MAX · 周剩 91%"),
    ),
    (
        "AGY Antigravity",
        ("Pi Local oMLX", "qwen3-coder-next", "本地 M3 Ultra · 免配额"),
    ),
];

pub fn cycle_demo_provider_preset(cur: &str) -> (&'static str, &'static str, &'static str) {
    match_str(
        DEMO_PROVIDER_CYCLE_PRESET_TABLE,
        cur,
        "DEMO_PROVIDER_CYCLE_PRESET_TABLE unique",
    )
    .unwrap_or(("Codex OAuth", "gpt-5.3-codex", "PLUS · 周剩 82%"))
}

// @table:decisions id=ha_ui.demo_model_cycle_preset object=DemoModelCyclePreset module=wire_tables
pub const DEMO_MODEL_CYCLE_PRESET_TABLE: &[(&str, &str)] = &[
    ("gpt-5.3-codex", "gpt-5.4-pro"),
    ("gpt-5.4-pro", "claude-opus-4-6"),
];

pub fn cycle_demo_model_preset(cur: &str) -> &'static str {
    match_str(
        DEMO_MODEL_CYCLE_PRESET_TABLE,
        cur,
        "DEMO_MODEL_CYCLE_PRESET_TABLE unique",
    )
    .unwrap_or("gpt-5.3-codex")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerSlashCommand {
    Compact,
    New,
    Side,
    Clear,
}

// @table:protocols id=ha_ui.composer_slash_command_wire object=ComposerSlashCommand module=wire_tables direction=inbound protocol=ui-composer-slash-command-wire
pub const COMPOSER_SLASH_COMMAND_WIRE_TABLE: &[(&str, ComposerSlashCommand)] = &[
    ("/compact", ComposerSlashCommand::Compact),
    ("/new", ComposerSlashCommand::New),
    ("/side", ComposerSlashCommand::Side),
    ("/clear", ComposerSlashCommand::Clear),
];

pub fn parse_composer_slash_command(raw: &str) -> Option<ComposerSlashCommand> {
    match_str(
        COMPOSER_SLASH_COMMAND_WIRE_TABLE,
        raw,
        "COMPOSER_SLASH_COMMAND_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.message_transition_event_wire object=V2MessageTransitionEvent module=wire_tables direction=inbound protocol=ui-message-transition-event-wire
pub const MESSAGE_TRANSITION_EVENT_WIRE_TABLE: &[(&str, crate::V2MessageTransitionEvent)] = &[
    ("select_toggle", crate::V2MessageTransitionEvent::SelectToggle),
    ("enter_edit", crate::V2MessageTransitionEvent::EnterEdit),
    ("cancel_edit", crate::V2MessageTransitionEvent::CancelEdit),
    ("submit_edit", crate::V2MessageTransitionEvent::SubmitEdit),
    ("toggle_more", crate::V2MessageTransitionEvent::ToggleMore),
];

pub fn parse_message_transition_event_wire(raw: &str) -> crate::V2MessageTransitionEvent {
    match_str(
        MESSAGE_TRANSITION_EVENT_WIRE_TABLE,
        raw.trim(),
        "MESSAGE_TRANSITION_EVENT_WIRE_TABLE unique",
    )
    .unwrap_or(crate::V2MessageTransitionEvent::Clear)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiTaskOpLocalEffect {
    SetArchived(bool),
    ClearApproval,
    StatusOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiTaskOpSpec {
    pub next_status: Option<TaskStatus>,
    pub local_effect: UiTaskOpLocalEffect,
}

// @table:protocols id=ha_ui.task_op_wire_spec object=UiTaskOpSpec module=wire_tables direction=inbound protocol=ui-task-op-wire
pub const UI_TASK_OP_WIRE_SPEC_TABLE: &[(&str, UiTaskOpSpec)] = &[
    (
        "accept_close",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Succeeded),
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "archive",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Succeeded),
            local_effect: UiTaskOpLocalEffect::SetArchived(true),
        },
    ),
    (
        "unarchive",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Succeeded),
            local_effect: UiTaskOpLocalEffect::SetArchived(false),
        },
    ),
    (
        "stop",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Stopped),
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "resume",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Running),
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "reopen",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Running),
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "approve",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Running),
            local_effect: UiTaskOpLocalEffect::ClearApproval,
        },
    ),
    (
        "reject",
        UiTaskOpSpec {
            next_status: Some(TaskStatus::Failed),
            local_effect: UiTaskOpLocalEffect::ClearApproval,
        },
    ),
    (
        "audit",
        UiTaskOpSpec {
            next_status: None,
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "approval_audit",
        UiTaskOpSpec {
            next_status: None,
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "inspect_stall",
        UiTaskOpSpec {
            next_status: None,
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
    (
        "remove",
        UiTaskOpSpec {
            next_status: None,
            local_effect: UiTaskOpLocalEffect::StatusOnly,
        },
    ),
];

pub fn parse_ui_task_op_wire(op: &str) -> Option<UiTaskOpSpec> {
    match_str(
        UI_TASK_OP_WIRE_SPEC_TABLE,
        op,
        "UI_TASK_OP_WIRE_SPEC_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteFlagToggleWire {
    QqGateway,
    SandboxFence,
    LowPower,
    ApplyOta,
}

// @table:protocols id=ha_ui.remote_flag_toggle_wire object=RemoteFlagToggleWire module=wire_tables direction=inbound protocol=ui-remote-flag-toggle-wire
pub const REMOTE_FLAG_TOGGLE_WIRE_TABLE: &[(&str, RemoteFlagToggleWire)] = &[
    ("qq_gateway", RemoteFlagToggleWire::QqGateway),
    ("sandbox_fence", RemoteFlagToggleWire::SandboxFence),
    ("low_power", RemoteFlagToggleWire::LowPower),
    ("apply_ota", RemoteFlagToggleWire::ApplyOta),
];

pub fn parse_remote_flag_toggle_wire(raw: &str) -> Option<RemoteFlagToggleWire> {
    match_str(
        REMOTE_FLAG_TOGGLE_WIRE_TABLE,
        raw,
        "REMOTE_FLAG_TOGGLE_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.mobile_exec_tab_wire object=MobileExecTabWire module=wire_tables direction=inbound protocol=ui-mobile-exec-tab-wire
pub const MOBILE_EXEC_TAB_WIRE_TABLE: &[(&str, &str)] = &[
    ("shell", "shell"),
    ("browser", "browser"),
];

pub fn normalize_mobile_exec_tab_wire(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(MOBILE_EXEC_TAB_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("MOBILE_EXEC_TAB_WIRE_TABLE unique")
    .map(|r| r.1)
    .unwrap_or("screen")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedUiSurface {
    Shell,
    Spaces,
    Stream,
    Composer,
    Inject,
    Pulse,
    Panels,
    Settings,
}

// @table:protocols id=ha_ui.named_ui_surface_wire object=NamedUiSurface module=wire_tables direction=inbound protocol=ui-named-surface-wire
pub const NAMED_UI_SURFACE_WIRE_TABLE: &[(&str, NamedUiSurface)] = &[
    ("shell", NamedUiSurface::Shell),
    ("c1", NamedUiSurface::Shell),
    ("spaces", NamedUiSurface::Spaces),
    ("c2", NamedUiSurface::Spaces),
    ("stream", NamedUiSurface::Stream),
    ("c3", NamedUiSurface::Stream),
    ("composer", NamedUiSurface::Composer),
    ("c4", NamedUiSurface::Composer),
    ("inject", NamedUiSurface::Inject),
    ("c4_drawer", NamedUiSurface::Inject),
    ("pulse", NamedUiSurface::Pulse),
    ("c5", NamedUiSurface::Pulse),
    ("panels", NamedUiSurface::Panels),
    ("c6", NamedUiSurface::Panels),
    ("settings", NamedUiSurface::Settings),
    ("c7", NamedUiSurface::Settings),
];

pub fn parse_named_ui_surface(raw: &str) -> Option<NamedUiSurface> {
    match_str(
        NAMED_UI_SURFACE_WIRE_TABLE,
        raw.trim(),
        "NAMED_UI_SURFACE_WIRE_TABLE unique",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmUiCommandKind {
    Boot,
    Navigate,
    DispatchAction,
    RenderShellDiff,
    RenderShell,
    RenderSurface,
    RenderMarkdown,
    NormalizeEndpoint,
    RenderIcon,
}

// @table:protocols id=ha_ui.wasm_ui_command_wire object=WasmUiCommandKind module=wire_tables direction=inbound protocol=ui-wasm-command-wire
pub const WASM_UI_COMMAND_WIRE_TABLE: &[(&str, WasmUiCommandKind)] = &[
    ("boot", WasmUiCommandKind::Boot),
    ("navigate", WasmUiCommandKind::Navigate),
    ("dispatch_action", WasmUiCommandKind::DispatchAction),
    ("render_shell_diff", WasmUiCommandKind::RenderShellDiff),
    ("render_shell", WasmUiCommandKind::RenderShell),
    ("render_surface", WasmUiCommandKind::RenderSurface),
    ("render_markdown", WasmUiCommandKind::RenderMarkdown),
    ("normalize_endpoint", WasmUiCommandKind::NormalizeEndpoint),
    ("render_icon", WasmUiCommandKind::RenderIcon),
];

pub fn parse_wasm_ui_command_kind(cmd: &str) -> Option<WasmUiCommandKind> {
    match_str(
        WASM_UI_COMMAND_WIRE_TABLE,
        cmd,
        "WASM_UI_COMMAND_WIRE_TABLE unique",
    )
}

// @table:protocols id=ha_ui.dot_semantic_wire object=DotSemantic module=wire_tables direction=inbound protocol=ui-dot-semantic-wire
pub const DOT_SEMANTIC_WIRE_TABLE: &[(&str, crate::icons::DotSemantic)] = &[
    ("normal", crate::icons::DotSemantic::Normal),
    ("abnormal", crate::icons::DotSemantic::Abnormal),
];

pub fn parse_dot_semantic_wire(raw: &str) -> crate::icons::DotSemantic {
    match_str(
        DOT_SEMANTIC_WIRE_TABLE,
        raw,
        "DOT_SEMANTIC_WIRE_TABLE unique",
    )
    .unwrap_or(crate::icons::DotSemantic::None)
}

// @table:protocols id=ha_ui.preview_drawer_kind_wire object=DrawerKind module=wire_tables direction=inbound protocol=ui-preview-drawer-kind-wire
pub const PREVIEW_DRAWER_KIND_WIRE_TABLE: &[(&str, crate::ops::DrawerKind)] = &[
    ("media_preview", crate::ops::DrawerKind::MediaPreview),
    ("html_preview", crate::ops::DrawerKind::HtmlPreview),
    ("markdown_preview", crate::ops::DrawerKind::MarkdownPreview),
    ("model_picker", crate::ops::DrawerKind::ModelPicker),
    ("mcp_picker", crate::ops::DrawerKind::McpPicker),
    ("context", crate::ops::DrawerKind::ContextLayers),
    ("context_layers", crate::ops::DrawerKind::ContextLayers),
    ("paths_modal", crate::ops::DrawerKind::AllowedPaths),
    ("allowed_paths", crate::ops::DrawerKind::AllowedPaths),
    ("approvals", crate::ops::DrawerKind::CeoPulseApprovals),
    ("ceo_pulse_approvals", crate::ops::DrawerKind::CeoPulseApprovals),
    ("global_workers", crate::ops::DrawerKind::GlobalWorkers),
    ("workers_distribution", crate::ops::DrawerKind::GlobalWorkers),
    ("mobile_exec", crate::ops::DrawerKind::MobileExec),
];

pub fn parse_preview_drawer_kind_wire(raw: &str) -> crate::ops::DrawerKind {
    match_str(
        PREVIEW_DRAWER_KIND_WIRE_TABLE,
        raw,
        "PREVIEW_DRAWER_KIND_WIRE_TABLE unique",
    )
    .unwrap_or(crate::ops::DrawerKind::ChangesDiff)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiPresentationModePolicy {
    pub debug_mode: bool,
    pub show_debug_strip: bool,
    pub show_scope_debug_entries: bool,
    pub show_inline_telemetry: bool,
    pub show_inline_thinking: bool,
    pub show_inline_tree_chrome: bool,
    pub show_inline_trace_link: bool,
    pub show_step_speed_telemetry: bool,
    pub collapse_background_tasks_bar: bool,
    pub show_historical_tool_traces: bool,
    pub show_full_conclusion_chrome: bool,
    pub show_board_member_telemetry: bool,
}

// @table:decisions id=ha_ui.presentation_mode_policy object=UiPresentationModePolicy module=wire_tables
pub const UI_PRESENTATION_MODE_POLICY_TABLE: &[UiPresentationModePolicy] = &[
    UiPresentationModePolicy {
        debug_mode: false,
        show_debug_strip: false,
        show_scope_debug_entries: false,
        show_inline_telemetry: false,
        show_inline_thinking: false,
        show_inline_tree_chrome: false,
        show_inline_trace_link: false,
        show_step_speed_telemetry: false,
        collapse_background_tasks_bar: true,
        show_historical_tool_traces: false,
        show_full_conclusion_chrome: false,
        show_board_member_telemetry: false,
    },
    UiPresentationModePolicy {
        debug_mode: true,
        show_debug_strip: true,
        show_scope_debug_entries: true,
        show_inline_telemetry: true,
        show_inline_thinking: true,
        show_inline_tree_chrome: true,
        show_inline_trace_link: true,
        show_step_speed_telemetry: true,
        collapse_background_tasks_bar: false,
        show_historical_tool_traces: true,
        show_full_conclusion_chrome: true,
        show_board_member_telemetry: true,
    },
];

pub fn resolve_ui_presentation_policy(debug_mode: bool) -> &'static UiPresentationModePolicy {
    match appsdk_table_engine::find_rule(UI_PRESENTATION_MODE_POLICY_TABLE, |r| {
        r.debug_mode == debug_mode
    }) {
        Ok(Some(policy)) => policy,
        _ => &UI_PRESENTATION_MODE_POLICY_TABLE[0],
    }
}

// @table:protocols id=ha_ui.board_subview_wire object=BoardSubviewWire module=wire_tables direction=inbound protocol=ui-board-subview-wire
pub const BOARD_SUBVIEW_WIRE_TABLE: &[(&str, &str)] = &[
    ("list", "list"),
    ("dag", "dag"),
];

pub fn normalize_board_subview(raw: &str) -> &'static str {
    match_str(
        BOARD_SUBVIEW_WIRE_TABLE,
        raw.trim(),
        "BOARD_SUBVIEW_WIRE_TABLE unique",
    )
    .unwrap_or("list")
}
