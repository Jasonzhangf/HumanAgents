//! Table-mediated wire protocol codecs and journal/event discriminators for `ha-runtime`.
//!
//! Centralizes `@table:protocols` rules outside `ha-runtime` (per compile-gate `G2` and `G15`)
//! so runtime orchestration performs zero handwritten multi-literal string matching.

use ha_types::MemoryTargetScope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalBrowserBackendKind {
    EgoBrowser,
    AndroidWebview,
    ChromeCdp,
}

// @table:protocols id=ha_operators.rt_local_browser_backend_wire object=RtLocalBrowserBackend module=runtime_wire_op direction=inbound protocol=rt-local-browser-backend-wire
pub const LOCAL_BROWSER_BACKEND_WIRE_TABLE: &[(&str, LocalBrowserBackendKind)] = &[
    ("ego-browser", LocalBrowserBackendKind::EgoBrowser),
    ("android-webview", LocalBrowserBackendKind::AndroidWebview),
];

pub fn classify_local_browser_backend(raw: &str) -> LocalBrowserBackendKind {
    appsdk_table_engine::find_rule(LOCAL_BROWSER_BACKEND_WIRE_TABLE, |r| r.0 == raw)
        .expect("LOCAL_BROWSER_BACKEND_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
        .unwrap_or(LocalBrowserBackendKind::ChromeCdp)
}

// @table:protocols id=ha_operators.rt_chat_session_kind_sub_override object=RtChatSessionKindSubOverride module=runtime_wire_op direction=inbound protocol=rt-chat-session-kind-sub-override
pub const CHAT_SESSION_KIND_SUB_OVERRIDE_WIRE_TABLE: &[(&str, bool)] = &[
    ("sub", true),
    ("side", true),
    ("new", false),
    ("session", false),
];

pub fn parse_chat_session_sub_override_wire(kind: Option<&str>) -> Option<bool> {
    let trimmed = kind?.trim();
    appsdk_table_engine::find_rule(CHAT_SESSION_KIND_SUB_OVERRIDE_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("CHAT_SESSION_KIND_SUB_OVERRIDE_WIRE_TABLE must have unique keys")
    .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSessionSearchStateFilter {
    Active,
    History,
    All,
}

impl ChatSessionSearchStateFilter {
    pub fn matches_is_active(self, is_active: bool) -> bool {
        match self {
            Self::Active => is_active,
            Self::History => !is_active,
            Self::All => true,
        }
    }
}

// @table:protocols id=ha_operators.rt_chat_session_search_state_wire object=RtChatSessionSearchState module=runtime_wire_op direction=inbound protocol=rt-chat-session-search-state-wire
pub const CHAT_SESSION_SEARCH_STATE_WIRE_TABLE: &[(&str, ChatSessionSearchStateFilter)] = &[
    ("active", ChatSessionSearchStateFilter::Active),
    ("history", ChatSessionSearchStateFilter::History),
];

pub fn parse_chat_session_search_state_wire(raw: &str) -> ChatSessionSearchStateFilter {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(CHAT_SESSION_SEARCH_STATE_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("CHAT_SESSION_SEARCH_STATE_WIRE_TABLE must have unique keys")
    .map(|r| r.1)
    .unwrap_or(ChatSessionSearchStateFilter::All)
}

// @table:protocols id=ha_operators.rt_non_git_fingerprint_ignored_dir object=RtNonGitFingerprintIgnoredDir module=runtime_wire_op direction=inbound protocol=rt-non-git-fingerprint-ignored-dir
pub const NON_GIT_FINGERPRINT_IGNORED_DIR_TABLE: &[(&str, bool)] = &[
    (".git", true),
    ("node_modules", true),
    ("target", true),
    (".next", true),
    ("dist", true),
];

pub fn is_non_git_fingerprint_ignored_dir(name: &str) -> bool {
    appsdk_table_engine::find_rule(NON_GIT_FINGERPRINT_IGNORED_DIR_TABLE, |r| r.0 == name)
        .expect("NON_GIT_FINGERPRINT_IGNORED_DIR_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxListStatusFilter {
    Queued,
    Claimed,
    Done,
    Active,
    All,
}

// @table:protocols id=ha_operators.rt_inbox_list_status_filter_wire object=RtInboxListStatusFilter module=runtime_wire_op direction=inbound protocol=rt-inbox-list-status-filter-wire
pub const INBOX_LIST_STATUS_FILTER_WIRE_TABLE: &[(&str, InboxListStatusFilter, bool)] = &[
    ("queued", InboxListStatusFilter::Queued, false),
    ("claimed", InboxListStatusFilter::Claimed, false),
    ("done", InboxListStatusFilter::Done, true),
    ("active", InboxListStatusFilter::Active, false),
    ("all", InboxListStatusFilter::All, true),
];

pub fn inbox_status_filter_includes_done(status_filter: Option<&str>) -> bool {
    let Some(raw) = status_filter else {
        return false;
    };
    appsdk_table_engine::find_rule(INBOX_LIST_STATUS_FILTER_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(raw.trim())
    })
    .expect("INBOX_LIST_STATUS_FILTER_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.2)
}

pub fn parse_inbox_list_status_filter(raw: &str) -> InboxListStatusFilter {
    appsdk_table_engine::find_rule(INBOX_LIST_STATUS_FILTER_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(raw.trim())
    })
    .expect("INBOX_LIST_STATUS_FILTER_WIRE_TABLE must have unique keys")
    .map(|r| r.1)
    .unwrap_or(InboxListStatusFilter::All)
}

// @table:protocols id=ha_operators.rt_checkpoint_human_input_source object=RtCheckpointHumanInputSource module=runtime_wire_op direction=inbound protocol=rt-checkpoint-human-input-source
pub const CHECKPOINT_HUMAN_INPUT_SOURCE_WIRE_TABLE: &[(&str, bool, bool)] = &[
    ("user", true, false),
    ("steer", true, true),
    ("user_followup", true, true),
];

pub fn is_checkpoint_human_input_source(source: Option<&str>) -> bool {
    let Some(raw) = source else {
        return false;
    };
    appsdk_table_engine::find_rule(CHECKPOINT_HUMAN_INPUT_SOURCE_WIRE_TABLE, |r| r.0 == raw)
        .expect("CHECKPOINT_HUMAN_INPUT_SOURCE_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

pub fn is_checkpoint_steering_followup_source(source: Option<&str>) -> bool {
    let Some(raw) = source else {
        return false;
    };
    appsdk_table_engine::find_rule(CHECKPOINT_HUMAN_INPUT_SOURCE_WIRE_TABLE, |r| r.0 == raw)
        .expect("CHECKPOINT_HUMAN_INPUT_SOURCE_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.2)
}

// @table:protocols id=ha_operators.rt_swarm_read_transcript_journal_kind object=RtSwarmReadTranscriptJournalKind module=runtime_wire_op direction=inbound protocol=rt-swarm-read-transcript-journal-kind
pub const SWARM_READ_TRANSCRIPT_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("task.input", true),
    ("model.text", true),
    ("tool.call", true),
    ("tool.result", true),
    ("checkpoint", true),
    ("checkpoint.saved", true),
    ("checkpoint.rollback", true),
    ("checkpoint.edited", true),
    ("task.blocked", true),
];

pub fn is_swarm_read_transcript_journal_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(SWARM_READ_TRANSCRIPT_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("SWARM_READ_TRANSCRIPT_JOURNAL_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryProposeScopeWire {
    Target(MemoryTargetScope),
    RetiredErpSkill,
}

// @table:protocols id=ha_operators.rt_memory_propose_scope_wire object=RtMemoryProposeScope module=runtime_wire_op direction=inbound protocol=rt-memory-propose-scope-wire
pub const MEMORY_PROPOSE_SCOPE_WIRE_TABLE: &[(&str, MemoryProposeScopeWire)] = &[
    (
        "user_preference",
        MemoryProposeScopeWire::Target(MemoryTargetScope::UserPreference),
    ),
    (
        "global_memory",
        MemoryProposeScopeWire::Target(MemoryTargetScope::GlobalMemory),
    ),
    ("erp_skill", MemoryProposeScopeWire::RetiredErpSkill),
    (
        "project_memory",
        MemoryProposeScopeWire::Target(MemoryTargetScope::ProjectMemory),
    ),
];

pub fn parse_memory_propose_scope_wire(raw: &str) -> MemoryProposeScopeWire {
    appsdk_table_engine::find_rule(MEMORY_PROPOSE_SCOPE_WIRE_TABLE, |r| r.0 == raw)
        .expect("MEMORY_PROPOSE_SCOPE_WIRE_TABLE must have unique keys")
        .map(|r| r.1.clone())
        .unwrap_or(MemoryProposeScopeWire::Target(
            MemoryTargetScope::ProjectMemory,
        ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserHabitsTargetKind {
    User,
    Memory,
}

// @table:protocols id=ha_operators.rt_user_habits_target_wire object=RtUserHabitsTarget module=runtime_wire_op direction=inbound protocol=rt-user-habits-target-wire
pub const USER_HABITS_TARGET_WIRE_TABLE: &[(&str, UserHabitsTargetKind)] = &[
    ("user", UserHabitsTargetKind::User),
    ("", UserHabitsTargetKind::User),
    ("memory", UserHabitsTargetKind::Memory),
];

pub fn parse_user_habits_target_wire(raw: &str) -> Option<UserHabitsTargetKind> {
    appsdk_table_engine::find_rule(USER_HABITS_TARGET_WIRE_TABLE, |r| r.0 == raw)
        .expect("USER_HABITS_TARGET_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharterReadScopeWire {
    Base,
    Directory,
    Project,
}

// @table:protocols id=ha_operators.rt_charter_read_scope_wire object=RtCharterReadScope module=runtime_wire_op direction=inbound protocol=rt-charter-read-scope-wire
pub const CHARTER_READ_SCOPE_WIRE_TABLE: &[(&str, CharterReadScopeWire)] = &[
    ("base", CharterReadScopeWire::Base),
    ("directory", CharterReadScopeWire::Directory),
    ("project", CharterReadScopeWire::Project),
    ("", CharterReadScopeWire::Project),
];

pub fn parse_charter_read_scope_wire(raw: &str) -> Option<CharterReadScopeWire> {
    appsdk_table_engine::find_rule(CHARTER_READ_SCOPE_WIRE_TABLE, |r| r.0 == raw)
        .expect("CHARTER_READ_SCOPE_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_file_hub_transfer_action_wire object=RtFileHubTransferAction module=runtime_wire_op direction=inbound protocol=rt-file-hub-transfer-action-wire
pub const FILE_HUB_TRANSFER_ACTION_WIRE_TABLE: &[(&str, bool)] = &[
    ("put", true),
    ("pull", true),
];

pub fn is_file_hub_transfer_action(action: &str) -> bool {
    appsdk_table_engine::find_rule(FILE_HUB_TRANSFER_ACTION_WIRE_TABLE, |r| r.0 == action)
        .expect("FILE_HUB_TRANSFER_ACTION_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_file_sync_transfer_action_wire object=RtFileSyncTransferAction module=runtime_wire_op direction=inbound protocol=rt-file-sync-transfer-action-wire
pub const FILE_SYNC_TRANSFER_ACTION_WIRE_TABLE: &[(&str, bool)] = &[
    ("publish", true),
    ("pull", true),
];

pub fn is_file_sync_transfer_action(action: &str) -> bool {
    appsdk_table_engine::find_rule(FILE_SYNC_TRANSFER_ACTION_WIRE_TABLE, |r| r.0 == action)
        .expect("FILE_SYNC_TRANSFER_ACTION_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpEventsManageAction {
    Subscribe,
    Unsubscribe,
    Pause,
    Resume,
}

// @table:protocols id=ha_operators.rt_mcp_events_manage_action_wire object=RtMcpEventsManageAction module=runtime_wire_op direction=inbound protocol=rt-mcp-events-manage-action-wire
pub const MCP_EVENTS_MANAGE_ACTION_WIRE_TABLE: &[(&str, McpEventsManageAction)] = &[
    ("subscribe", McpEventsManageAction::Subscribe),
    ("unsubscribe", McpEventsManageAction::Unsubscribe),
    ("pause", McpEventsManageAction::Pause),
    ("resume", McpEventsManageAction::Resume),
];

pub fn parse_mcp_events_manage_action(raw: &str) -> Option<McpEventsManageAction> {
    appsdk_table_engine::find_rule(MCP_EVENTS_MANAGE_ACTION_WIRE_TABLE, |r| r.0 == raw)
        .expect("MCP_EVENTS_MANAGE_ACTION_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_user_correction_truthy_wire object=RtUserCorrectionTruthy module=runtime_wire_op direction=inbound protocol=rt-user-correction-truthy-wire
pub const USER_CORRECTION_TRUTHY_WIRE_TABLE: &[(&str, bool)] = &[
    ("1", true),
    ("true", true),
    ("yes", true),
];

pub fn is_truthy_user_correction_wire(raw: &str) -> bool {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(USER_CORRECTION_TRUTHY_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("USER_CORRECTION_TRUTHY_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_one_strike_revoke_outcome_wire object=RtOneStrikeRevokeOutcome module=runtime_wire_op direction=inbound protocol=rt-one-strike-revoke-outcome-wire
pub const ONE_STRIKE_REVOKE_OUTCOME_WIRE_TABLE: &[(&str, bool)] = &[
    ("failed", true),
    ("stopped", true),
];

pub fn is_one_strike_revoke_outcome_wire(outcome: &str) -> bool {
    appsdk_table_engine::find_rule(ONE_STRIKE_REVOKE_OUTCOME_WIRE_TABLE, |r| r.0 == outcome)
        .expect("ONE_STRIKE_REVOKE_OUTCOME_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_task_recovery_attempt_journal_kind object=RtTaskRecoveryAttemptJournalKind module=runtime_wire_op direction=inbound protocol=rt-task-recovery-attempt-journal-kind
pub const TASK_RECOVERY_ATTEMPT_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("task.queued", true),
    ("task.started", true),
];

pub fn is_task_recovery_attempt_journal_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(TASK_RECOVERY_ATTEMPT_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("TASK_RECOVERY_ATTEMPT_JOURNAL_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_task_inspect_step_journal_kind object=RtTaskInspectStepJournalKind module=runtime_wire_op direction=inbound protocol=rt-task-inspect-step-journal-kind
pub const TASK_INSPECT_STEP_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("tool.call", true),
    ("tool.result", true),
    ("model.text", true),
    ("task.error", true),
    ("task.blocked", true),
    ("approval.requested", true),
    ("checkpoint.saved", true),
];

pub fn is_task_inspect_step_journal_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(TASK_INSPECT_STEP_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("TASK_INSPECT_STEP_JOURNAL_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_task_input_source_flag_key object=RtTaskInputSourceFlagKey module=runtime_wire_op direction=outbound protocol=rt-task-input-source-flag-key
pub const TASK_INPUT_SOURCE_FLAG_KEY_WIRE_TABLE: &[(&str, &str)] = &[
    ("steer", "isSteer"),
    ("answer", "isAnswer"),
];

pub fn task_input_source_flag_key(source: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(TASK_INPUT_SOURCE_FLAG_KEY_WIRE_TABLE, |r| r.0 == source)
        .expect("TASK_INPUT_SOURCE_FLAG_KEY_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_human_principal_agent_key object=RtHumanPrincipalAgentKey module=runtime_wire_op direction=inbound protocol=rt-human-principal-agent-key
pub const HUMAN_PRINCIPAL_AGENT_KEY_WIRE_TABLE: &[(&str, bool)] = &[
    ("", true),
    ("user", true),
    ("human", true),
];

pub fn is_empty_or_human_principal_key(raw: &str) -> bool {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(HUMAN_PRINCIPAL_AGENT_KEY_WIRE_TABLE, |r| r.0 == trimmed)
        .expect("HUMAN_PRINCIPAL_AGENT_KEY_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_generated_image_ext_wire object=RtGeneratedImageExt module=runtime_wire_op direction=inbound protocol=rt-generated-image-ext-wire
pub const GENERATED_IMAGE_EXT_WIRE_TABLE: &[(&str, bool)] = &[
    ("png", true),
    ("jpg", true),
    ("jpeg", true),
    ("webp", true),
    ("gif", true),
];

pub fn is_generated_image_file_ext(ext: &str) -> bool {
    appsdk_table_engine::find_rule(GENERATED_IMAGE_EXT_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(ext)
    })
    .expect("GENERATED_IMAGE_EXT_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_responses_image_terminal_event object=RtResponsesImageTerminalEvent module=runtime_wire_op direction=inbound protocol=rt-responses-image-terminal-event
pub const RESPONSES_IMAGE_TERMINAL_EVENT_WIRE_TABLE: &[(&str, bool)] = &[
    ("response.completed", true),
    ("response.done", true),
];

pub fn is_responses_image_terminal_event(event_type: &str) -> bool {
    appsdk_table_engine::find_rule(RESPONSES_IMAGE_TERMINAL_EVENT_WIRE_TABLE, |r| {
        r.0 == event_type
    })
    .expect("RESPONSES_IMAGE_TERMINAL_EVENT_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_terminal_intake_stage_wire object=RtTerminalIntakeStage module=runtime_wire_op direction=inbound protocol=rt-terminal-intake-stage-wire
pub const TERMINAL_INTAKE_STAGE_WIRE_TABLE: &[(&str, bool)] = &[
    ("done", true),
    ("failed", true),
    ("cancelled", true),
];

pub fn is_terminal_intake_stage_wire(stage: &str) -> bool {
    appsdk_table_engine::find_rule(TERMINAL_INTAKE_STAGE_WIRE_TABLE, |r| r.0 == stage)
        .expect("TERMINAL_INTAKE_STAGE_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingMemoryJournalKind {
    Pending,
    Reviewed,
    Approved,
    Removed,
}

// @table:protocols id=ha_operators.rt_pending_memory_journal_kind object=RtPendingMemoryJournalKind module=runtime_wire_op direction=inbound protocol=rt-pending-memory-journal-kind
pub const PENDING_MEMORY_JOURNAL_KIND_WIRE_TABLE: &[(&str, PendingMemoryJournalKind)] = &[
    ("memory.pending", PendingMemoryJournalKind::Pending),
    ("memory.reviewed", PendingMemoryJournalKind::Reviewed),
    ("memory.approved", PendingMemoryJournalKind::Approved),
    ("memory.removed", PendingMemoryJournalKind::Removed),
];

pub fn parse_pending_memory_journal_kind(kind: &str) -> Option<PendingMemoryJournalKind> {
    appsdk_table_engine::find_rule(PENDING_MEMORY_JOURNAL_KIND_WIRE_TABLE, |r| r.0 == kind)
        .expect("PENDING_MEMORY_JOURNAL_KIND_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownUpdateModeWire {
    Replace,
    Append,
}

// @table:protocols id=ha_operators.rt_markdown_update_mode_wire object=RtMarkdownUpdateMode module=runtime_wire_op direction=inbound protocol=rt-markdown-update-mode-wire
pub const MARKDOWN_UPDATE_MODE_WIRE_TABLE: &[(&str, MarkdownUpdateModeWire)] = &[
    ("replace", MarkdownUpdateModeWire::Replace),
    ("append", MarkdownUpdateModeWire::Append),
    ("", MarkdownUpdateModeWire::Append),
];

pub fn parse_markdown_update_mode_wire(mode: &str) -> Option<MarkdownUpdateModeWire> {
    let trimmed = mode.trim();
    appsdk_table_engine::find_rule(MARKDOWN_UPDATE_MODE_WIRE_TABLE, |r| r.0 == trimmed)
        .expect("MARKDOWN_UPDATE_MODE_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_android_key_global_action_wire object=RtAndroidKeyGlobalAction module=runtime_wire_op direction=inbound protocol=rt-android-key-global-action-wire
pub const ANDROID_KEY_GLOBAL_ACTION_WIRE_TABLE: &[(&str, &str, bool)] = &[
    ("3", "home", false),
    ("KEYCODE_HOME", "home", false),
    ("HOME", "home", false),
    ("4", "back", false),
    ("KEYCODE_BACK", "back", false),
    ("BACK", "back", false),
    ("24", "volume_up", false),
    ("KEYCODE_VOLUME_UP", "volume_up", false),
    ("VOLUME_UP", "volume_up", false),
    ("25", "volume_down", false),
    ("KEYCODE_VOLUME_DOWN", "volume_down", false),
    ("VOLUME_DOWN", "volume_down", false),
    ("26", "power_dialog", true),
    ("KEYCODE_POWER", "power_dialog", true),
    ("POWER", "power_dialog", true),
    ("POWER_DIALOG", "power_dialog", true),
    ("82", "menu", false),
    ("KEYCODE_MENU", "menu", false),
    ("MENU", "menu", false),
    ("187", "recents", false),
    ("KEYCODE_APP_SWITCH", "recents", false),
    ("RECENTS", "recents", false),
    ("APP_SWITCH", "recents", false),
    ("223", "lock_screen", true),
    ("KEYCODE_SLEEP", "lock_screen", true),
    ("SLEEP", "lock_screen", true),
    ("LOCK_SCREEN", "lock_screen", false),
];

pub fn lookup_android_key_global_action_wire(raw_str: &str) -> Option<&'static str> {
    let trimmed = raw_str.trim();
    appsdk_table_engine::find_rule(ANDROID_KEY_GLOBAL_ACTION_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("ANDROID_KEY_GLOBAL_ACTION_WIRE_TABLE must have unique keys")
    .map(|r| r.1)
}

pub fn is_android_power_or_sleep_key_wire(raw_str: &str) -> bool {
    let trimmed = raw_str.trim();
    appsdk_table_engine::find_rule(ANDROID_KEY_GLOBAL_ACTION_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("ANDROID_KEY_GLOBAL_ACTION_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.2)
}

// @table:protocols id=ha_operators.rt_android_global_key_a11y_action object=RtAndroidGlobalKeyA11yAction module=runtime_wire_op direction=inbound protocol=rt-android-global-key-a11y-action
pub const ANDROID_GLOBAL_KEY_A11Y_ACTION_WIRE_TABLE: &[(&str, bool)] = &[
    ("global_action", true),
    ("keyevent", true),
];

pub fn is_android_global_key_a11y_action(raw_action: &str) -> bool {
    let trimmed = raw_action.trim();
    appsdk_table_engine::find_rule(ANDROID_GLOBAL_KEY_A11Y_ACTION_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("ANDROID_GLOBAL_KEY_A11Y_ACTION_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VScreenActSubAction {
    Click,
    Swipe,
    SetText,
    GlobalAction,
}

// @table:protocols id=ha_operators.rt_vscreen_act_sub_action_wire object=RtVScreenActSubAction module=runtime_wire_op direction=inbound protocol=rt-vscreen-act-sub-action-wire
pub const VSCREEN_ACT_SUB_ACTION_WIRE_TABLE: &[(&str, VScreenActSubAction)] = &[
    ("tap", VScreenActSubAction::Click),
    ("click", VScreenActSubAction::Click),
    ("swipe", VScreenActSubAction::Swipe),
    ("text", VScreenActSubAction::SetText),
    ("set_text", VScreenActSubAction::SetText),
    ("keyevent", VScreenActSubAction::GlobalAction),
    ("global_action", VScreenActSubAction::GlobalAction),
];

pub fn parse_vscreen_act_sub_action(sub: &str) -> Option<VScreenActSubAction> {
    appsdk_table_engine::find_rule(VSCREEN_ACT_SUB_ACTION_WIRE_TABLE, |r| r.0 == sub)
        .expect("VSCREEN_ACT_SUB_ACTION_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRecoveryWaveJournalKind {
    HealthyStep,
    TaskError,
    TaskInput,
}

// @table:protocols id=ha_operators.rt_auto_recovery_wave_journal_kind object=RtAutoRecoveryWaveJournalKind module=runtime_wire_op direction=inbound protocol=rt-auto-recovery-wave-journal-kind
pub const AUTO_RECOVERY_WAVE_JOURNAL_KIND_TABLE: &[(&str, AutoRecoveryWaveJournalKind)] = &[
    ("model.text", AutoRecoveryWaveJournalKind::HealthyStep),
    ("model.reasoning", AutoRecoveryWaveJournalKind::HealthyStep),
    ("tool.call", AutoRecoveryWaveJournalKind::HealthyStep),
    ("task.error", AutoRecoveryWaveJournalKind::TaskError),
    ("task.failed", AutoRecoveryWaveJournalKind::TaskError),
    ("task.input", AutoRecoveryWaveJournalKind::TaskInput),
];

pub fn classify_auto_recovery_wave_journal_kind(kind: &str) -> Option<AutoRecoveryWaveJournalKind> {
    appsdk_table_engine::find_rule(AUTO_RECOVERY_WAVE_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("AUTO_RECOVERY_WAVE_JOURNAL_KIND_TABLE must have unique keys")
        .map(|r| r.1)
}

pub fn is_turn_execution_journal_kind(kind: &str) -> bool {
    classify_auto_recovery_wave_journal_kind(kind)
        == Some(AutoRecoveryWaveJournalKind::HealthyStep)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrailingRetryJournalKind {
    HealthyProgress,
    TaskRetry,
}

// @table:protocols id=ha_operators.rt_trailing_retry_journal_kind object=RtTrailingRetryJournalKind module=runtime_wire_op direction=inbound protocol=rt-trailing-retry-journal-kind
pub const TRAILING_RETRY_JOURNAL_KIND_TABLE: &[(&str, TrailingRetryJournalKind)] = &[
    ("model.text", TrailingRetryJournalKind::HealthyProgress),
    ("model.reasoning", TrailingRetryJournalKind::HealthyProgress),
    ("tool.call", TrailingRetryJournalKind::HealthyProgress),
    ("tool.result", TrailingRetryJournalKind::HealthyProgress),
    ("task.retry", TrailingRetryJournalKind::TaskRetry),
];

pub fn classify_trailing_retry_journal_kind(kind: &str) -> Option<TrailingRetryJournalKind> {
    appsdk_table_engine::find_rule(TRAILING_RETRY_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("TRAILING_RETRY_JOURNAL_KIND_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_plugin_discovery_reserved_dir object=RtPluginDiscoveryReservedDir module=runtime_wire_op direction=inbound protocol=rt-plugin-discovery-reserved-dir
pub const PLUGIN_DISCOVERY_RESERVED_DIR_TABLE: &[(&str, bool)] = &[
    ("run", true),
    ("rehearsals", true),
];

pub fn is_plugin_discovery_reserved_dir(name: &str) -> bool {
    appsdk_table_engine::find_rule(PLUGIN_DISCOVERY_RESERVED_DIR_TABLE, |r| r.0 == name)
        .expect("PLUGIN_DISCOVERY_RESERVED_DIR_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmOperatorExportKind {
    Memory,
    HaAlloc,
    HaEval,
}

// @table:protocols id=ha_operators.rt_wasm_operator_export_wire object=RtWasmOperatorExport module=runtime_wire_op direction=inbound protocol=rt-wasm-operator-export-wire
pub const WASM_OPERATOR_EXPORT_WIRE_TABLE: &[(&str, WasmOperatorExportKind)] = &[
    ("memory", WasmOperatorExportKind::Memory),
    ("ha_alloc", WasmOperatorExportKind::HaAlloc),
    ("ha_eval", WasmOperatorExportKind::HaEval),
];

pub fn parse_wasm_operator_export_wire(name: &str) -> Option<WasmOperatorExportKind> {
    appsdk_table_engine::find_rule(WASM_OPERATOR_EXPORT_WIRE_TABLE, |r| r.0 == name)
        .expect("WASM_OPERATOR_EXPORT_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_tech_master_overridable_role_key object=RtTechMasterOverridableRoleKey module=runtime_wire_op direction=inbound protocol=rt-tech-master-overridable-role-key
pub const TECH_MASTER_LINEAGE_OVERRIDABLE_ROLE_KEY_TABLE: &[(&str, bool)] = &[
    ("worker", true),
    ("implicit", true),
];

pub fn is_tech_master_lineage_overridable_role_key(role_key: &str) -> bool {
    appsdk_table_engine::find_rule(TECH_MASTER_LINEAGE_OVERRIDABLE_ROLE_KEY_TABLE, |r| {
        r.0 == role_key
    })
    .expect("TECH_MASTER_LINEAGE_OVERRIDABLE_ROLE_KEY_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_chat_reset_boundary_journal_kind object=RtChatResetBoundaryJournalKind module=runtime_wire_op direction=inbound protocol=rt-chat-reset-boundary-journal-kind
pub const CHAT_RESET_BOUNDARY_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("chat.clear", true),
    ("chat.session_new", true),
    ("chat.compact", true),
];

pub fn is_chat_reset_boundary_journal_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(CHAT_RESET_BOUNDARY_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("CHAT_RESET_BOUNDARY_JOURNAL_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_swarm_board_role_mention_token object=RtSwarmBoardRoleMentionToken module=runtime_wire_op direction=inbound protocol=rt-swarm-board-role-mention-token
pub const SWARM_BOARD_ROLE_MENTION_TOKEN_TABLE: &[(&str, bool)] = &[
    ("all", true),
    ("ceo", true),
    ("explicit", true),
    ("leader", true),
    ("lead", true),
    ("coordinator", true),
    ("implicit", true),
    ("worker", true),
    ("reviewer", true),
    ("auditor", true),
    ("tech_master", true),
];

pub fn is_swarm_board_role_mention_token(token: &str) -> bool {
    appsdk_table_engine::find_rule(SWARM_BOARD_ROLE_MENTION_TOKEN_TABLE, |r| r.0 == token)
        .expect("SWARM_BOARD_ROLE_MENTION_TOKEN_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmMemberAliasBucket {
    Lead,
    Reviewer,
    Auditor,
    Worker,
}

// @table:protocols id=ha_operators.rt_swarm_member_role_alias_bucket object=RtSwarmMemberRoleAliasBucket module=runtime_wire_op direction=inbound protocol=rt-swarm-member-role-alias-bucket
pub const SWARM_MEMBER_ROLE_ALIAS_BUCKET_TABLE: &[(&str, SwarmMemberAliasBucket)] = &[
    ("lead", SwarmMemberAliasBucket::Lead),
    ("leader", SwarmMemberAliasBucket::Lead),
    ("reviewer", SwarmMemberAliasBucket::Reviewer),
    ("auditor", SwarmMemberAliasBucket::Auditor),
];

pub fn classify_swarm_member_alias_bucket(role_tag: &str) -> SwarmMemberAliasBucket {
    appsdk_table_engine::find_rule(SWARM_MEMBER_ROLE_ALIAS_BUCKET_TABLE, |r| r.0 == role_tag)
        .expect("SWARM_MEMBER_ROLE_ALIAS_BUCKET_TABLE must have unique keys")
        .map(|r| r.1)
        .unwrap_or(SwarmMemberAliasBucket::Worker)
}

pub fn is_swarm_lead_role_tag(role_tag: &str) -> bool {
    classify_swarm_member_alias_bucket(role_tag) == SwarmMemberAliasBucket::Lead
}

// @table:protocols id=ha_operators.rt_swarm_board_leader_like_mention object=RtSwarmBoardLeaderLikeMention module=runtime_wire_op direction=inbound protocol=rt-swarm-board-leader-like-mention
pub const SWARM_BOARD_LEADER_LIKE_MENTION_TABLE: &[(&str, bool)] = &[
    ("leader", true),
    ("lead", true),
    ("coordinator", true),
    ("implicit", true),
];

pub fn is_swarm_board_leader_like_mention(token: &str) -> bool {
    appsdk_table_engine::find_rule(SWARM_BOARD_LEADER_LIKE_MENTION_TABLE, |r| r.0 == token)
        .expect("SWARM_BOARD_LEADER_LIKE_MENTION_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_reviewer_turn_boundary_journal_kind object=RtReviewerTurnBoundaryJournalKind module=runtime_wire_op direction=inbound protocol=rt-reviewer-turn-boundary-journal-kind
pub const REVIEWER_TURN_BOUNDARY_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("task.reopened", true),
    ("task.started", true),
];

pub fn is_reviewer_turn_boundary_journal_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(REVIEWER_TURN_BOUNDARY_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("REVIEWER_TURN_BOUNDARY_JOURNAL_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionTranscriptJournalKind {
    TaskInput,
    ModelText,
    ToolCall,
    ToolResult,
}

// @table:protocols id=ha_operators.rt_compaction_transcript_journal_kind object=RtCompactionTranscriptJournalKind module=runtime_wire_op direction=inbound protocol=rt-compaction-transcript-journal-kind
pub const COMPACTION_TRANSCRIPT_JOURNAL_KIND_TABLE: &[(&str, CompactionTranscriptJournalKind)] = &[
    ("task.input", CompactionTranscriptJournalKind::TaskInput),
    ("model.text", CompactionTranscriptJournalKind::ModelText),
    ("tool.call", CompactionTranscriptJournalKind::ToolCall),
    ("tool.result", CompactionTranscriptJournalKind::ToolResult),
];

pub fn parse_compaction_transcript_journal_kind(
    kind: &str,
) -> Option<CompactionTranscriptJournalKind> {
    appsdk_table_engine::find_rule(COMPACTION_TRANSCRIPT_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("COMPACTION_TRANSCRIPT_JOURNAL_KIND_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.rt_resource_ledger_tracked_tool object=RtResourceLedgerTrackedTool module=runtime_wire_op direction=inbound protocol=rt-resource-ledger-tracked-tool
pub const RESOURCE_LEDGER_TRACKED_TOOL_TABLE: &[(&str, bool)] = &[
    ("browser.op", true),
    ("exec_command", true),
    ("exec.run", true),
    ("exec.op", true),
    ("write_file", true),
    ("edit_file", true),
];

pub fn is_resource_ledger_tracked_tool(name: &str) -> bool {
    appsdk_table_engine::find_rule(RESOURCE_LEDGER_TRACKED_TOOL_TABLE, |r| r.0 == name)
        .expect("RESOURCE_LEDGER_TRACKED_TOOL_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_read_file_info_tool_wire object=RtReadFileInfoTool module=runtime_wire_op direction=inbound protocol=rt-read-file-info-tool-wire
pub const READ_FILE_INFO_TOOL_WIRE_TABLE: &[(&str, bool)] = &[
    ("read_file", true),
    ("file.read", true),
];

pub fn is_read_file_info_tool(name: &str) -> bool {
    appsdk_table_engine::find_rule(READ_FILE_INFO_TOOL_WIRE_TABLE, |r| r.0 == name)
        .expect("READ_FILE_INFO_TOOL_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_tool_invocation_journal_kind object=RtToolInvocationJournalKind module=runtime_wire_op direction=inbound protocol=rt-tool-invocation-journal-kind
pub const TOOL_INVOCATION_JOURNAL_KIND_TABLE: &[(&str, bool)] = &[
    ("tool.call", true),
    ("tool.result", true),
];

pub fn is_tool_invocation_journal_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(TOOL_INVOCATION_JOURNAL_KIND_TABLE, |r| r.0 == kind)
        .expect("TOOL_INVOCATION_JOURNAL_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_binary_relay_content_type object=RtBinaryRelayContentType module=runtime_wire_op direction=inbound protocol=rt-binary-relay-content-type
pub const BINARY_RELAY_CONTENT_TYPE_WIRE_TABLE: &[(&str, bool)] = &[
    ("application/octet-stream", true),
    ("application/wasm", true),
    ("application/vnd.android.package-archive", true),
    ("application/pdf", true),
];

pub fn is_exact_binary_relay_content_type(ct_lower: &str) -> bool {
    appsdk_table_engine::find_rule(BINARY_RELAY_CONTENT_TYPE_WIRE_TABLE, |r| r.0 == ct_lower)
        .expect("BINARY_RELAY_CONTENT_TYPE_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_zterm_file_hub_sse_event object=RtZtermFileHubSseEvent module=runtime_wire_op direction=inbound protocol=rt-zterm-file-hub-sse-event
pub const ZTERM_FILE_HUB_SSE_EVENT_WIRE_TABLE: &[(&str, bool)] = &[
    ("file_hub_item", true),
    ("file_hub_item_removed", true),
];

pub fn is_zterm_file_hub_sse_event(event_name: &str) -> bool {
    appsdk_table_engine::find_rule(ZTERM_FILE_HUB_SSE_EVENT_WIRE_TABLE, |r| {
        r.0 == event_name
    })
    .expect("ZTERM_FILE_HUB_SSE_EVENT_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.rt_zterm_tunnel_forwarded_header object=RtZtermTunnelForwardedHeader module=runtime_wire_op direction=inbound protocol=rt-zterm-tunnel-forwarded-header
pub const ZTERM_TUNNEL_FORWARDED_HEADER_WIRE_TABLE: &[(&str, bool)] = &[
    ("content-type", true),
    ("accept", true),
    ("authorization", true),
    ("x-ha-node-id", true),
    ("x-ha-principal", true),
    ("range", true),
    ("if-none-match", true),
];

pub fn is_zterm_tunnel_forwarded_header(lower_header: &str) -> bool {
    appsdk_table_engine::find_rule(ZTERM_TUNNEL_FORWARDED_HEADER_WIRE_TABLE, |r| {
        r.0 == lower_header
    })
    .expect("ZTERM_TUNNEL_FORWARDED_HEADER_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZTermRelayPeerSignalKind {
    HaPing,
    HaHttpReq,
    HaSseSub,
}

// @table:protocols id=ha_operators.rt_zterm_relay_peer_signal_wire object=RtZtermRelayPeerSignal module=runtime_wire_op direction=inbound protocol=rt-zterm-relay-peer-signal-wire
pub const ZTERM_RELAY_PEER_SIGNAL_WIRE_TABLE: &[(&str, ZTermRelayPeerSignalKind)] = &[
    ("ha-ping", ZTermRelayPeerSignalKind::HaPing),
    ("ha-http-req", ZTermRelayPeerSignalKind::HaHttpReq),
    ("ha-sse-sub", ZTermRelayPeerSignalKind::HaSseSub),
];

pub fn parse_zterm_relay_peer_signal_kind(msg_type: &str) -> Option<ZTermRelayPeerSignalKind> {
    appsdk_table_engine::find_rule(ZTERM_RELAY_PEER_SIGNAL_WIRE_TABLE, |r| r.0 == msg_type)
        .expect("ZTERM_RELAY_PEER_SIGNAL_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave2_batch3_runtime_wire_tables() {
        assert_eq!(
            classify_local_browser_backend("ego-browser"),
            LocalBrowserBackendKind::EgoBrowser
        );
        assert_eq!(
            classify_local_browser_backend("android-webview"),
            LocalBrowserBackendKind::AndroidWebview
        );
        assert_eq!(
            classify_local_browser_backend("chrome"),
            LocalBrowserBackendKind::ChromeCdp
        );

        assert_eq!(parse_chat_session_sub_override_wire(Some("SIDE")), Some(true));
        assert_eq!(parse_chat_session_sub_override_wire(Some("session")), Some(false));
        assert_eq!(parse_chat_session_sub_override_wire(Some("other")), None);

        let st_active = parse_chat_session_search_state_wire("Active");
        assert_eq!(st_active, ChatSessionSearchStateFilter::Active);
        assert!(st_active.matches_is_active(true));
        assert!(!st_active.matches_is_active(false));
        assert_eq!(
            parse_chat_session_search_state_wire("unknown"),
            ChatSessionSearchStateFilter::All
        );

        assert!(is_non_git_fingerprint_ignored_dir("node_modules"));
        assert!(!is_non_git_fingerprint_ignored_dir("src"));

        assert!(inbox_status_filter_includes_done(Some("done")));
        assert!(inbox_status_filter_includes_done(Some("ALL")));
        assert!(!inbox_status_filter_includes_done(Some("active")));
        assert_eq!(
            parse_inbox_list_status_filter("claimed"),
            InboxListStatusFilter::Claimed
        );

        assert!(is_checkpoint_human_input_source(Some("user")));
        assert!(!is_checkpoint_steering_followup_source(Some("user")));
        assert!(is_checkpoint_steering_followup_source(Some("steer")));

        assert!(is_swarm_read_transcript_journal_kind("checkpoint.saved"));
        assert!(!is_swarm_read_transcript_journal_kind("task.started"));

        assert_eq!(
            parse_memory_propose_scope_wire("erp_skill"),
            MemoryProposeScopeWire::RetiredErpSkill
        );
        assert_eq!(
            parse_memory_propose_scope_wire("other"),
            MemoryProposeScopeWire::Target(MemoryTargetScope::ProjectMemory)
        );

        assert_eq!(
            parse_user_habits_target_wire(""),
            Some(UserHabitsTargetKind::User)
        );
        assert_eq!(
            parse_user_habits_target_wire("memory"),
            Some(UserHabitsTargetKind::Memory)
        );
        assert_eq!(parse_user_habits_target_wire("invalid"), None);

        assert_eq!(
            parse_charter_read_scope_wire("base"),
            Some(CharterReadScopeWire::Base)
        );
        assert_eq!(
            parse_charter_read_scope_wire(""),
            Some(CharterReadScopeWire::Project)
        );

        assert!(is_file_hub_transfer_action("put"));
        assert!(!is_file_hub_transfer_action("list"));
        assert!(is_file_sync_transfer_action("publish"));
        assert!(!is_file_sync_transfer_action("status"));

        assert_eq!(
            parse_mcp_events_manage_action("subscribe"),
            Some(McpEventsManageAction::Subscribe)
        );
        assert!(is_truthy_user_correction_wire("YES"));
        assert!(!is_truthy_user_correction_wire("0"));
        assert!(is_one_strike_revoke_outcome_wire("failed"));
        assert!(!is_one_strike_revoke_outcome_wire("succeeded"));

        assert!(is_task_recovery_attempt_journal_kind("task.started"));
        assert!(is_task_inspect_step_journal_kind("approval.requested"));
        assert_eq!(task_input_source_flag_key("steer"), Some("isSteer"));
        assert_eq!(task_input_source_flag_key("answer"), Some("isAnswer"));
        assert_eq!(task_input_source_flag_key("user"), None);

        assert!(is_empty_or_human_principal_key("  human "));
        assert!(!is_empty_or_human_principal_key("global:ceo"));

        assert!(is_generated_image_file_ext("WEBP"));
        assert!(is_responses_image_terminal_event("response.completed"));
        assert!(is_terminal_intake_stage_wire("cancelled"));

        assert_eq!(
            parse_pending_memory_journal_kind("memory.approved"),
            Some(PendingMemoryJournalKind::Approved)
        );
        assert_eq!(
            parse_markdown_update_mode_wire(" replace "),
            Some(MarkdownUpdateModeWire::Replace)
        );

        assert_eq!(
            lookup_android_key_global_action_wire("KEYCODE_APP_SWITCH"),
            Some("recents")
        );
        assert!(is_android_power_or_sleep_key_wire("KEYCODE_SLEEP"));
        assert!(!is_android_power_or_sleep_key_wire("LOCK_SCREEN"));
        assert!(is_android_global_key_a11y_action("KeyEvent"));
        assert_eq!(
            parse_vscreen_act_sub_action("tap"),
            Some(VScreenActSubAction::Click)
        );

        assert!(is_turn_execution_journal_kind("model.reasoning"));
        assert_eq!(
            classify_trailing_retry_journal_kind("task.retry"),
            Some(TrailingRetryJournalKind::TaskRetry)
        );

        assert!(is_plugin_discovery_reserved_dir("rehearsals"));
        assert_eq!(
            parse_wasm_operator_export_wire("ha_eval"),
            Some(WasmOperatorExportKind::HaEval)
        );
        assert!(is_tech_master_lineage_overridable_role_key("worker"));
        assert!(is_chat_reset_boundary_journal_kind("chat.compact"));
        assert!(is_swarm_board_role_mention_token("tech_master"));
        assert!(is_swarm_lead_role_tag("leader"));
        assert!(is_swarm_board_leader_like_mention("coordinator"));
        assert!(is_reviewer_turn_boundary_journal_kind("task.reopened"));
        assert_eq!(
            parse_compaction_transcript_journal_kind("tool.result"),
            Some(CompactionTranscriptJournalKind::ToolResult)
        );
        assert!(is_resource_ledger_tracked_tool("browser.op"));
        assert!(is_read_file_info_tool("file.read"));
        assert!(is_tool_invocation_journal_kind("tool.call"));
        assert!(is_exact_binary_relay_content_type("application/wasm"));
        assert!(is_zterm_file_hub_sse_event("file_hub_item"));
        assert!(is_zterm_tunnel_forwarded_header("x-ha-principal"));
        assert_eq!(
            parse_zterm_relay_peer_signal_kind("ha-sse-sub"),
            Some(ZTermRelayPeerSignalKind::HaSseSub)
        );
    }
}
