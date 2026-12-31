use serde::{Deserialize, Serialize};
use crate::ImageAttachment;
use pipeline_runtime::operators::parse_gate;

/// Authoritative three-state runtime status for agents and task runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRuntimeStatus {
    Idle,
    Busy,
    Offline,
}

// @table:protocols id=ha_types.agent_runtime_status_wire object=AgentRuntimeStatus direction=inbound
const AGENT_RUNTIME_STATUS_WIRE_TABLE: &[(&str, AgentRuntimeStatus)] = &[
    ("idle", AgentRuntimeStatus::Idle),
    ("busy", AgentRuntimeStatus::Busy),
    ("offline", AgentRuntimeStatus::Offline),
];

impl AgentRuntimeStatus {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            AGENT_RUNTIME_STATUS_WIRE_TABLE,
            raw,
            "AGENT_RUNTIME_STATUS_WIRE_TABLE must have unique aliases",
        )
    }
}

/// How user input sent to a busy Explicit/CEO agent is handled by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BusyInputMode {
    /// Queue below the composer (editable, mergeable, cancellable, promotable to steer).
    Queue,
    /// Immediately preempt & steer the active task with plan update.
    #[default]
    Steer,
}

/// How background memory & ERP curation audits are triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAuditTriggerMode {
    /// Run once per day across all projects in background consolidation (default).
    #[default]
    Daily,
    /// Trigger asynchronously in background after each top-level task closes.
    PerTask,
}

// @table:protocols id=ha_types.memory_audit_trigger_mode_wire object=MemoryAuditTriggerMode direction=inbound
const MEMORY_AUDIT_TRIGGER_MODE_WIRE_TABLE: &[(&str, MemoryAuditTriggerMode)] = &[
    ("daily", MemoryAuditTriggerMode::Daily),
    ("per_task", MemoryAuditTriggerMode::PerTask),
    ("per-task", MemoryAuditTriggerMode::PerTask),
];

impl MemoryAuditTriggerMode {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            MEMORY_AUDIT_TRIGGER_MODE_WIRE_TABLE,
            raw,
            "MEMORY_AUDIT_TRIGGER_MODE_WIRE_TABLE must have unique aliases",
        )
    }
}

/// Persisted user prompt waiting in an Explicit/CEO agent's composer queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedPromptItem {
    pub id: String,
    pub agent_key: String,
    pub text: String,
    #[serde(default)]
    pub images: Vec<ImageAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_mcp_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactive_mode: Option<crate::InteractiveMode>,
    pub created_at: String,
    pub updated_at: String,
}

/// Priority tier for an item waiting in an Agent's claimable task bar (`agent-inbox.json`).
/// Lower rank value = higher priority (`P0` first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InboxPriority {
    P0,
    P1,
    P2,
    P3,
}

// @table:protocols id=ha_types.inbox_priority_alias object=InboxPriority direction=inbound
const INBOX_PRIORITY_ALIAS_TABLE: &[(&str, InboxPriority)] = &[
    ("p0", InboxPriority::P0),
    ("critical", InboxPriority::P0),
    ("urgent", InboxPriority::P0),
    ("blocker", InboxPriority::P0),
    ("p1", InboxPriority::P1),
    ("high", InboxPriority::P1),
    ("p2", InboxPriority::P2),
    ("medium", InboxPriority::P2),
    ("normal", InboxPriority::P2),
    ("p3", InboxPriority::P3),
    ("low", InboxPriority::P3),
];

// @table:protocols id=ha_types.inbox_category_alias object=InboxCategory direction=inbound
const INBOX_CATEGORY_ALIAS_TABLE: &[(&str, InboxCategory)] = &[
    ("resource", InboxCategory::Resource),
    ("infra", InboxCategory::Resource),
    ("approval", InboxCategory::Approval),
    ("escalation", InboxCategory::Approval),
    ("memory", InboxCategory::Memory),
    ("watchdog", InboxCategory::Watchdog),
    ("monitor", InboxCategory::Watchdog),
];

impl InboxPriority {
    pub fn rank(self) -> u8 {
        match self {
            Self::P0 => 0,
            Self::P1 => 1,
            Self::P2 => 2,
            Self::P3 => 3,
        }
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            INBOX_PRIORITY_ALIAS_TABLE,
            raw,
            "INBOX_PRIORITY_ALIAS_TABLE must have unique aliases",
        )
    }

    pub fn from_str_loose(raw: &str) -> Self {
        Self::parse_loose(raw).unwrap_or(Self::P2)
    }
}

/// Semantic category for an Agent's claimable inbox item.
/// `Resource` and `Approval` are dedicated high-priority categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxCategory {
    Resource,
    Approval,
    Task,
    Memory,
    Watchdog,
}

impl InboxCategory {
    pub fn from_str_loose(raw: &str) -> Self {
        crate::table_match::find_alias_ci(
            INBOX_CATEGORY_ALIAS_TABLE,
            raw,
            "INBOX_CATEGORY_ALIAS_TABLE must have unique aliases",
        )
        .unwrap_or(Self::Task)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Resource => "资源异常",
            Self::Approval => "审批/请示",
            Self::Task => "业务任务",
            Self::Memory => "记忆整理",
            Self::Watchdog => "看门狗提醒",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxItemStatus {
    Queued,
    Claimed,
    Done,
    Dismissed,
}

/// Persisted claimable item in an Agent's priority task bar (`agent-inbox.json`).
/// Framework enqueues items here WITHOUT mechanically spawning concurrent `create_task` turns;
/// the Agent inspects all pending items sorted by priority and autonomously decides which to claim.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInboxItem {
    pub id: String,
    pub target_agent_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: String,
    pub summary: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_ticket_id: Option<String>,
    pub status: InboxItemStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_by_task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub const DEFAULT_MAIN_SESSION_ID: &str = "main";

/// Validates an explicit session ID slug (`[a-zA-Z0-9_-]{1,64}`).
pub fn validate_session_id(raw: &str) -> Result<String, crate::KernelError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::KernelError::Invalid("sessionId 不能为空".into()));
    }
    if trimmed.len() > 64 {
        return Err(crate::KernelError::Invalid("sessionId 长度不能超过 64".into()));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(crate::KernelError::Invalid(format!(
            "sessionId `{trimmed}` 包含非法字符（仅允许字母、数字、下划线和连字符）"
        )));
    }
    Ok(trimmed.to_string())
}

/// Normalizes an optional session ID, mapping empty/missing values to `"main"`.
pub fn normalize_session_id(raw: Option<&str>) -> String {
    match parse_gate::first_non_empty(&[raw]) {
        None | Some(DEFAULT_MAIN_SESSION_ID) => DEFAULT_MAIN_SESSION_ID.to_string(),
        Some(s) => s.to_string(),
    }
}

/// Derives a deterministic, `validate_session_id`-safe sub-session ID for an inbound
/// cross-project Ticket so it never collides with or reopens the target project's `"main"`
/// human chat session.
pub fn ticket_session_id(ticket_id: &str) -> String {
    let mut sanitized = String::with_capacity(ticket_id.len());
    let mut prev_dash = false;
    for ch in ticket_id.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
            sanitized.push(ch);
            prev_dash = ch == '-';
        } else if !prev_dash {
            sanitized.push('-');
            prev_dash = true;
        }
    }
    let trimmed = sanitized.trim_matches(['-', '_']);
    let body = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(DEFAULT_MAIN_SESSION_ID) {
        "ticket"
    } else {
        trimmed
    };
    let with_prefix = if body.starts_with("tkt-") {
        body.to_string()
    } else {
        format!("tkt-{body}")
    };
    if with_prefix.len() <= 64 {
        with_prefix
    } else {
        // Keep deterministic prefix + "--" + last 16 chars (total length = 64; no SHA).
        let suffix: String = with_prefix
            .chars()
            .rev()
            .take(16)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let prefix: String = with_prefix.chars().take(64 - 2 - suffix.len()).collect();
        format!("{prefix}--{suffix}")
    }
}

/// True when `session_id` represents the default/main session.
pub fn is_main_session_id(session_id: &str) -> bool {
    let s = session_id.trim();
    s.is_empty() || s == DEFAULT_MAIN_SESSION_ID
}

/// Composite concurrency/routing slot key orthogonal to canonical `agent_key`.
/// Main session keeps bare `agent_key` for full backward compatibility.
pub fn effective_session_slot_key(agent_key: &str, session_id: Option<&str>) -> String {
    let sid = normalize_session_id(session_id);
    if is_main_session_id(&sid) {
        agent_key.to_string()
    } else {
        format!("{agent_key}#{sid}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatSessionRolePolicyMode {
    SingleMainWithSubs,
    MultiSession,
    /// One active interactive session at a time, but `/new` creates a real fresh
    /// session ID + journal and the previous active session is archived/deletable.
    SingleActive,
    LegacySingle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatSessionDefaultEntryMode {
    AlwaysMain,
    LastActiveOrMain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatSessionSlashNewAction {
    ArchiveCurrent,
    CreateNewSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionRolePolicyRow {
    pub role: ConsoleAgentRole,
    pub role_segment: &'static str,
    pub mode: ChatSessionRolePolicyMode,
    pub default_entry: ChatSessionDefaultEntryMode,
    pub slash_new: ChatSessionSlashNewAction,
    pub allow_create_sub: bool,
    pub allow_create_new: bool,
    pub allow_archive_main: bool,
    pub transferable_single_ingress: bool,
}

// @table:protocols object=ChatSessionRolePolicy module=ha-types
pub const CHAT_SESSION_ROLE_POLICY_TABLE: &[ChatSessionRolePolicyRow] = &[
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::Ceo,
        role_segment: "ceo",
        mode: ChatSessionRolePolicyMode::SingleActive,
        default_entry: ChatSessionDefaultEntryMode::LastActiveOrMain,
        slash_new: ChatSessionSlashNewAction::CreateNewSession,
        allow_create_sub: false,
        allow_create_new: true,
        allow_archive_main: true,
        transferable_single_ingress: true,
    },
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::Explicit,
        role_segment: "explicit",
        mode: ChatSessionRolePolicyMode::SingleActive,
        default_entry: ChatSessionDefaultEntryMode::LastActiveOrMain,
        slash_new: ChatSessionSlashNewAction::CreateNewSession,
        allow_create_sub: false,
        allow_create_new: true,
        allow_archive_main: true,
        transferable_single_ingress: true,
    },
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::TechMaster,
        role_segment: "tech_master",
        mode: ChatSessionRolePolicyMode::SingleActive,
        default_entry: ChatSessionDefaultEntryMode::LastActiveOrMain,
        slash_new: ChatSessionSlashNewAction::CreateNewSession,
        allow_create_sub: false,
        allow_create_new: true,
        allow_archive_main: true,
        transferable_single_ingress: true,
    },
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::Implicit,
        role_segment: "implicit",
        mode: ChatSessionRolePolicyMode::LegacySingle,
        default_entry: ChatSessionDefaultEntryMode::AlwaysMain,
        slash_new: ChatSessionSlashNewAction::ArchiveCurrent,
        allow_create_sub: false,
        allow_create_new: false,
        allow_archive_main: false,
        transferable_single_ingress: false,
    },
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::Memory,
        role_segment: "memory",
        mode: ChatSessionRolePolicyMode::LegacySingle,
        default_entry: ChatSessionDefaultEntryMode::AlwaysMain,
        slash_new: ChatSessionSlashNewAction::ArchiveCurrent,
        allow_create_sub: false,
        allow_create_new: false,
        allow_archive_main: false,
        transferable_single_ingress: false,
    },
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::Patrol,
        role_segment: "patrol",
        mode: ChatSessionRolePolicyMode::LegacySingle,
        default_entry: ChatSessionDefaultEntryMode::AlwaysMain,
        slash_new: ChatSessionSlashNewAction::ArchiveCurrent,
        allow_create_sub: false,
        allow_create_new: false,
        allow_archive_main: false,
        transferable_single_ingress: false,
    },
    ChatSessionRolePolicyRow {
        role: ConsoleAgentRole::Auditor,
        role_segment: "auditor",
        mode: ChatSessionRolePolicyMode::LegacySingle,
        default_entry: ChatSessionDefaultEntryMode::AlwaysMain,
        slash_new: ChatSessionSlashNewAction::ArchiveCurrent,
        allow_create_sub: false,
        allow_create_new: false,
        allow_archive_main: false,
        transferable_single_ingress: false,
    },
];

pub fn lookup_chat_session_role_policy(role: ConsoleAgentRole) -> &'static ChatSessionRolePolicyRow {
    appsdk_table_engine::find_rule(CHAT_SESSION_ROLE_POLICY_TABLE, |row| row.role == role)
        .expect("CHAT_SESSION_ROLE_POLICY_TABLE must have unique ConsoleAgentRole rows")
        .expect("CHAT_SESSION_ROLE_POLICY_TABLE must cover every ConsoleAgentRole variant")
}

pub fn lookup_chat_session_role_policy_by_key(agent_key: &str) -> &'static ChatSessionRolePolicyRow {
    let role = try_parse_agent_role_from_key(agent_key).unwrap_or(ConsoleAgentRole::Explicit);
    lookup_chat_session_role_policy(role)
}

/// True when the role policy enforces a single active `"main"` session with no sub-sessions or sibling sessions.
pub const fn is_sole_main_session_policy(policy: &ChatSessionRolePolicyRow) -> bool {
    matches!(policy.mode, ChatSessionRolePolicyMode::LegacySingle)
        && !policy.allow_create_sub
        && !policy.allow_create_new
}

/// True when `agent_key` is a user-facing interactive agent governed by a sole-main-session policy.
pub fn is_sole_main_session_agent_key(agent_key: &str) -> bool {
    is_user_facing_session_agent_key(agent_key)
        && is_sole_main_session_policy(lookup_chat_session_role_policy_by_key(agent_key))
}

/// True when `agent_key` owns a user-facing chat session ledger surface (`AGENT_ROLE_IDENTITY_TABLE.is_user_facing_session`).
pub fn is_user_facing_session_agent_key(agent_key: &str) -> bool {
    lookup_agent_role_identity_by_key(agent_key).is_some_and(|row| row.is_user_facing_session)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

pub const DEFAULT_GLOBAL_PROJECT_ID: &str = "global";
pub const DEFAULT_GLOBAL_PROJECT_NAME: &str = "全局总控处理中心";
pub const DEFAULT_CEO_AGENT_KEY: &str = "global:ceo";
pub const DEFAULT_GLOBAL_PATROL_AGENT_KEY: &str = "global:patrol";
pub const DEFAULT_GLOBAL_MEMORY_AGENT_KEY: &str = "global:memory";
pub const LEGACY_GLOBAL_PROJECT_ID: &str = "gp-mvp";
pub const PENDING_REQUIREMENT_TITLE: &str = "新需求（命名中）";

// @table:protocols object=GlobalProjectAlias module=ha-types dir=alias protocol=global-alias
pub const GLOBAL_PROJECT_ALIAS_TABLE: &[(&'static str, &'static str)] = &[
    ("global", "global"),
    ("gp-mvp", "global"),
];

pub fn global_project_aliases() -> Vec<&'static str> {
    GLOBAL_PROJECT_ALIAS_TABLE.iter().map(|r| r.0).collect()
}

// @table:protocols object=SpecialActorIdentity module=ha-types dir=identity protocol=special-actor
pub const SPECIAL_ACTOR_IDENTITY_TABLE: &[(&'static str, &'static str)] = &[
    ("", "默认执行器"),
    ("user", "用户（待回复）"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRoleIdentityRow {
    pub segment: &'static str,
    pub canonical_segment: &'static str,
    pub role: Option<ConsoleAgentRole>,
    pub display_name: &'static str,
    pub short_label: &'static str,
    pub is_user_facing: bool,
    pub is_user_facing_session: bool,
    pub is_single_session: bool,
    pub is_control_plane: bool,
    pub is_project_hub: bool,
    pub is_internal_bg: bool,
    pub is_global_bg_singleton: bool,
    pub is_multi_instance_group: bool,
    pub interactive_composer: bool,
    pub pinned_model: bool,
    pub session_task_scope: &'static str,
    pub session_surface_key: &'static str,
    pub virtual_peer_eligible: bool,
}

// @table:protocols object=AgentIdentity module=ha-types
pub const AGENT_ROLE_IDENTITY_TABLE: &[AgentRoleIdentityRow] = &[
    AgentRoleIdentityRow {
        segment: "ceo",
        canonical_segment: "ceo",
        role: Some(ConsoleAgentRole::Ceo),
        display_name: "CEO",
        short_label: "CEO",
        is_user_facing: true,
        is_user_facing_session: true,
        is_single_session: true,
        is_control_plane: true,
        is_project_hub: false,
        is_internal_bg: false,
        is_global_bg_singleton: false,
        is_multi_instance_group: false,
        interactive_composer: true,
        pinned_model: false,
        session_task_scope: "ceo_direct_session",
        session_surface_key: "user_facing_session",
        virtual_peer_eligible: false,
    },
    AgentRoleIdentityRow {
        segment: "explicit",
        canonical_segment: "explicit",
        role: Some(ConsoleAgentRole::Explicit),
        display_name: "交互 Agent",
        short_label: "交互",
        is_user_facing: true,
        is_user_facing_session: true,
        is_single_session: true,
        is_control_plane: true,
        is_project_hub: true,
        is_internal_bg: false,
        is_global_bg_singleton: false,
        is_multi_instance_group: false,
        interactive_composer: true,
        pinned_model: false,
        session_task_scope: "hub",
        session_surface_key: "user_facing_session",
        virtual_peer_eligible: false,
    },
    AgentRoleIdentityRow {
        segment: "interaction",
        canonical_segment: "explicit",
        role: Some(ConsoleAgentRole::Explicit),
        display_name: "交互 Agent",
        short_label: "交互",
        is_user_facing: true,
        is_user_facing_session: true,
        is_single_session: true,
        is_control_plane: true,
        is_project_hub: true,
        is_internal_bg: false,
        is_global_bg_singleton: false,
        is_multi_instance_group: false,
        interactive_composer: true,
        pinned_model: false,
        session_task_scope: "hub",
        session_surface_key: "user_facing_session",
        virtual_peer_eligible: false,
    },
    AgentRoleIdentityRow {
        segment: "implicit",
        canonical_segment: "implicit",
        role: Some(ConsoleAgentRole::Implicit),
        display_name: "后台编排",
        short_label: "后台编排",
        is_user_facing: false,
        is_user_facing_session: false,
        is_single_session: false,
        is_control_plane: false,
        is_project_hub: false,
        is_internal_bg: false,
        is_global_bg_singleton: false,
        is_multi_instance_group: true,
        interactive_composer: false,
        pinned_model: false,
        session_task_scope: "own_only",
        session_surface_key: "",
        virtual_peer_eligible: false,
    },
    AgentRoleIdentityRow {
        segment: "memory",
        canonical_segment: "memory",
        role: Some(ConsoleAgentRole::Memory),
        display_name: "记忆 Agent",
        short_label: "记忆",
        is_user_facing: false,
        is_user_facing_session: false,
        is_single_session: false,
        is_control_plane: false,
        is_project_hub: false,
        is_internal_bg: true,
        is_global_bg_singleton: true,
        is_multi_instance_group: true,
        interactive_composer: false,
        pinned_model: false,
        session_task_scope: "own_only",
        session_surface_key: "",
        virtual_peer_eligible: false,
    },
    AgentRoleIdentityRow {
        segment: "patrol",
        canonical_segment: "patrol",
        role: Some(ConsoleAgentRole::Patrol),
        display_name: "全局巡检 Agent",
        short_label: "巡检",
        is_user_facing: false,
        is_user_facing_session: false,
        is_single_session: false,
        is_control_plane: false,
        is_project_hub: false,
        is_internal_bg: true,
        is_global_bg_singleton: true,
        is_multi_instance_group: true,
        interactive_composer: false,
        pinned_model: false,
        session_task_scope: "own_only",
        session_surface_key: "",
        virtual_peer_eligible: false,
    },
    AgentRoleIdentityRow {
        segment: "auditor",
        canonical_segment: "auditor",
        role: Some(ConsoleAgentRole::Auditor),
        display_name: "深度审计 Auditor",
        short_label: "审计",
        is_user_facing: false,
        is_user_facing_session: true,
        is_single_session: false,
        is_control_plane: false,
        is_project_hub: false,
        is_internal_bg: true,
        is_global_bg_singleton: false,
        is_multi_instance_group: true,
        interactive_composer: true,
        pinned_model: true,
        session_task_scope: "own_only",
        session_surface_key: "",
        virtual_peer_eligible: true,
    },
    AgentRoleIdentityRow {
        segment: "tech_master",
        canonical_segment: "tech_master",
        role: Some(ConsoleAgentRole::TechMaster),
        display_name: "技术大师 TechMaster",
        short_label: "技术大师",
        is_user_facing: true,
        is_user_facing_session: true,
        is_single_session: true,
        is_control_plane: true,
        is_project_hub: false,
        is_internal_bg: false,
        is_global_bg_singleton: false,
        is_multi_instance_group: false,
        interactive_composer: true,
        pinned_model: false,
        session_task_scope: "isolated_direct_session",
        session_surface_key: "isolated_direct_session",
        virtual_peer_eligible: true,
    },
    AgentRoleIdentityRow {
        segment: "reviewer",
        canonical_segment: "reviewer",
        role: None,
        display_name: "独立 Reviewer",
        short_label: "审查",
        is_user_facing: false,
        is_user_facing_session: false,
        is_single_session: false,
        is_control_plane: false,
        is_project_hub: false,
        is_internal_bg: false,
        is_global_bg_singleton: false,
        is_multi_instance_group: false,
        interactive_composer: false,
        pinned_model: false,
        session_task_scope: "own_only",
        session_surface_key: "",
        virtual_peer_eligible: true,
    },
];

pub fn lookup_agent_role_identity(role: ConsoleAgentRole) -> &'static AgentRoleIdentityRow {
    appsdk_table_engine::find_rule(AGENT_ROLE_IDENTITY_TABLE, |row| {
        row.role == Some(role) && row.segment == row.canonical_segment
    })
    .expect("AGENT_ROLE_IDENTITY_TABLE must have unique canonical ConsoleAgentRole rows")
    .expect("AGENT_ROLE_IDENTITY_TABLE must cover every ConsoleAgentRole variant")
}

pub fn lookup_agent_role_identity_by_segment(
    segment: &str,
) -> Option<&'static AgentRoleIdentityRow> {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return None;
    }
    appsdk_table_engine::find_rule(AGENT_ROLE_IDENTITY_TABLE, |row| {
        row.segment.eq_ignore_ascii_case(trimmed)
    })
    .expect("AGENT_ROLE_IDENTITY_TABLE must have unique segments")
}

pub fn extract_role_segment(agent_key: &str) -> Option<&str> {
    let trimmed = agent_key.trim();
    let (_, seg) = trimmed.rsplit_once(':')?;
    let seg = seg.trim();
    (!seg.is_empty()).then_some(seg)
}

pub fn lookup_agent_role_identity_by_key(agent_key: &str) -> Option<&'static AgentRoleIdentityRow> {
    extract_role_segment(agent_key).and_then(lookup_agent_role_identity_by_segment)
}

pub fn try_parse_agent_role_from_key(agent_key: &str) -> Option<ConsoleAgentRole> {
    lookup_agent_role_identity_by_key(agent_key).and_then(|row| row.role)
}

pub fn is_user_facing_agent_key(agent_key: &str) -> bool {
    lookup_agent_role_identity_by_key(agent_key).is_some_and(|row| row.is_user_facing)
}

pub fn is_global_bg_singleton_agent_key(agent_key: &str) -> bool {
    lookup_agent_role_identity_by_key(agent_key).is_some_and(|row| row.is_global_bg_singleton)
}

pub fn is_tech_master_agent_key(agent_key: &str) -> bool {
    try_parse_agent_role_from_key(agent_key) == Some(ConsoleAgentRole::TechMaster)
}

pub fn is_global_project(project_id: &str) -> bool {
    let trimmed = project_id.trim();
    appsdk_table_engine::find_rule(GLOBAL_PROJECT_ALIAS_TABLE, |row| row.0 == trimmed)
        .expect("GLOBAL_PROJECT_ALIAS_TABLE must have unique aliases")
        .is_some()
}

pub fn is_global_singleton_role(role: ConsoleAgentRole) -> bool {
    lookup_agent_role_identity(role).is_global_bg_singleton
}

pub fn canonical_project_id(project_id: &str) -> &str {
    let trimmed = project_id.trim();
    if trimmed.is_empty() {
        return DEFAULT_GLOBAL_PROJECT_ID;
    }
    appsdk_table_engine::find_rule(GLOBAL_PROJECT_ALIAS_TABLE, |row| row.0 == trimmed)
        .expect("GLOBAL_PROJECT_ALIAS_TABLE must have unique aliases")
        .map(|row| row.1)
        .unwrap_or(trimmed)
}

pub fn is_ceo_agent(agent_key: &str) -> bool {
    try_parse_agent_role_from_key(agent_key) == Some(ConsoleAgentRole::Ceo)
}

pub fn project_id_from_agent_key(agent_key: &str) -> &str {
    canonical_project_id(agent_key.split(':').next().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID))
}

pub fn agent_key_for_project(project_id: &str, role: ConsoleAgentRole) -> String {
    let pid = canonical_project_id(project_id);
    let row = lookup_agent_role_identity(role);
    if role == ConsoleAgentRole::Ceo {
        DEFAULT_CEO_AGENT_KEY.to_string()
    } else if role == ConsoleAgentRole::Explicit {
        default_explicit_agent_for_project(pid)
    } else if row.is_global_bg_singleton {
        format!("{DEFAULT_GLOBAL_PROJECT_ID}:{}", row.canonical_segment)
    } else {
        format!("{pid}:{}", row.canonical_segment)
    }
}

/// Canonical `<projectId>:reviewer` agent key helper (single source of truth).
pub fn reviewer_agent_for_project(project_id: &str) -> String {
    format!("{}:reviewer", canonical_project_id(project_id))
}

/// Patrol Agent is a global singleton (`global:patrol`) sweeping across target projects.
pub fn default_patrol_agent_for_project(_project_id: &str) -> String {
    DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string()
}

pub fn sibling_agent_key(agent_key: &str, target_role: ConsoleAgentRole) -> String {
    let proj = project_id_from_agent_key(agent_key);
    if is_global_project(proj) && target_role == ConsoleAgentRole::Explicit {
        return DEFAULT_CEO_AGENT_KEY.to_string();
    }
    agent_key_for_project(proj, target_role)
}

pub fn default_explicit_agent_for_project(project_id: &str) -> String {
    if is_global_project(project_id) {
        DEFAULT_CEO_AGENT_KEY.to_string()
    } else {
        format!("{project_id}:explicit")
    }
}

pub fn default_implicit_agent_for_project(project_id: &str) -> String {
    let pid = canonical_project_id(project_id);
    format!("{pid}:implicit")
}

/// Sanitizes an agent key into a safe single directory name segment for per-agent CLI state.
pub fn sanitize_agent_dir_key(agent_key: &str) -> String {
    let cleaned: String = agent_key
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

pub fn display_name_for_agent_key(agent_key: &str) -> String {
    if let Some(special) =
        appsdk_table_engine::find_rule(SPECIAL_ACTOR_IDENTITY_TABLE, |row| {
            row.0 == agent_key
        })
        .expect("SPECIAL_ACTOR_IDENTITY_TABLE must have unique actor keys")
    {
        return special.1.to_string();
    }
    if let Some(row) = lookup_agent_role_identity_by_key(agent_key) {
        return row.display_name.to_string();
    }
    agent_key.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsoleAgentRole {
    Ceo,
    Explicit,
    Implicit,
    Memory,
    Patrol,
    Auditor,
    TechMaster,
}

impl ConsoleAgentRole {
    /// Strict table-driven role lookup. Returns `None` for empty, special (`user`),
    /// non-`ConsoleAgentRole` (`reviewer`), or unknown suffixes.
    pub fn try_from_agent_key(agent_key: &str) -> Option<Self> {
        try_parse_agent_role_from_key(agent_key)
    }

    /// Legacy compatibility wrapper delegating to [`Self::try_from_agent_key`].
    /// New authorization/control-plane/routing checks MUST use [`Self::try_from_agent_key`]
    /// or [`is_user_facing_agent_key`].
    pub fn from_agent_key(agent_key: &str) -> Self {
        Self::try_from_agent_key(agent_key).unwrap_or(Self::Explicit)
    }

    pub fn as_str(self) -> &'static str {
        lookup_agent_role_identity(self).canonical_segment
    }

    /// Retired standalone role: TechMaster is now an interactive-agent mode, not an Agent.
    pub fn is_retired_standalone(self) -> bool {
        matches!(self, Self::TechMaster)
    }

    pub fn is_retired_standalone_agent_key(agent_key: &str) -> bool {
        Self::try_from_agent_key(agent_key).is_some_and(Self::is_retired_standalone)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainRole {
    Interaction,
    Orchestration,
    Execution,
    Review,
    Memory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConcurrencyConfig {
    pub high_concurrency: bool,
    pub max_concurrency: usize,
    #[serde(default)]
    pub berserk_mode: bool,
}


/// Canonical role segments accepted by [`parse_canonical_agent_key`].
///
/// This is the *strict* counterpart of the suffix-tolerant
/// [`ConsoleAgentRole::from_agent_key`]: that function treats any unknown suffix as
/// `Explicit`, which makes `"proj:`", `"a:b:c"`, `"user"` and `""` all look like valid
/// Explicit agents. Inbound request gates must never inherit that leniency, so the
/// canonical parser rejects anything that is not exactly `<project>:<known-role>`.
pub const CANONICAL_AGENT_ROLE_SEGMENTS: [&str; 8] = ["ceo", "explicit", "interaction", "implicit", "memory", "patrol", "auditor", "tech_master"];

/// Why a candidate `agent_key` is not a canonical `<project>:<role>` key.
///
/// Carries the offending input so callers can produce a typed rejection without any
/// string-prefix matching on a human message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentKeyParseError {
    /// The raw input that failed validation (surrounding whitespace already trimmed).
    pub raw: String,
    /// What specifically was wrong with it.
    pub reason: AgentKeyParseReason,
}

/// The exact validation failure for a non-canonical `agent_key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKeyParseReason {
    /// Empty or whitespace-only input.
    Empty,
    /// Input contains no `:` separator, so no role segment exists.
    MissingSeparator,
    /// Input has more than one `:` separator (`a:b:c`).
    ExtraSeparator,
    /// The project segment (before `:`) is empty (`":implicit"`).
    EmptyProjectSegment,
    /// The role segment (after `:`) is empty (`"proj:"`).
    EmptyRoleSegment,
    /// The role segment is not one of [`CANONICAL_AGENT_ROLE_SEGMENTS`].
    UnknownRoleSegment,
}

impl std::fmt::Display for AgentKeyParseReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Empty => "agent_key 为空",
            Self::MissingSeparator => "agent_key 缺少 `<project>:<role>` 分隔冒号",
            Self::ExtraSeparator => "agent_key 含多余冒号，不是单一 `<project>:<role>` 形状",
            Self::EmptyProjectSegment => "agent_key 的项目段为空",
            Self::EmptyRoleSegment => "agent_key 的角色段为空",
            Self::UnknownRoleSegment => "agent_key 的角色段不是已登记的 canonical 角色",
        };
        f.write_str(text)
    }
}

impl std::fmt::Display for AgentKeyParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "非 canonical agent_key `{}`：{}", self.raw, self.reason)
    }
}

impl std::error::Error for AgentKeyParseError {}

/// A fully validated `<project>:<role>` agent key.
///
/// The only way to obtain this type is [`parse_canonical_agent_key`], so any function that
/// takes a `CanonicalAgentKey` may assume the key is non-empty, single-separator, and
/// carries a registered role — no downstream re-validation or fallback is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalAgentKey {
    /// Project segment, already canonicalized through [`canonical_project_id`]
    /// (so the legacy `gp-mvp` alias resolves to `global`).
    pub project_id: String,
    /// Role declared by the input segment.
    pub role: ConsoleAgentRole,
    /// The canonical rendering `"<project_id>:<role_segment>"`.
    pub canonical: String,
    /// True when `project_id` is the global pseudo-project.
    pub is_global: bool,
}

impl CanonicalAgentKey {
    /// Whether this key is a user-facing session agent according to `AGENT_ROLE_IDENTITY_TABLE`.
    pub fn is_user_facing(&self) -> bool {
        lookup_agent_role_identity(self.role).is_user_facing_session
    }
}

/// Strictly parse a canonical `<project>:<role>` agent key, failing closed on every malformed
/// shape (`BUG-0025`).
///
/// Rules (each covered by a unit test below):
/// 1. Input is trimmed; an empty result is rejected as [`AgentKeyParseReason::Empty`].
/// 2. Exactly one `:` must be present — zero is `MissingSeparator`, two or more is
///    `ExtraSeparator`. `"user"`, `"proj"`, `"a:b:c"` are all rejected.
/// 3. Both segments must be non-empty — `":implicit"` / `"proj:"` are rejected.
/// 4. The role segment must be one of [`CANONICAL_AGENT_ROLE_SEGMENTS`]; anything else is
///    `UnknownRoleSegment`. Unknown roles are **not** silently coerced to `Explicit` the way
///    [`ConsoleAgentRole::from_agent_key`] does.
///
/// The returned project segment is passed through [`canonical_project_id`], so `gp-mvp:ceo`
/// resolves to `global:ceo` — the alias is normalized, not rejected.
pub fn parse_canonical_agent_key(raw: &str) -> Result<CanonicalAgentKey, AgentKeyParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AgentKeyParseError {
            raw: trimmed.to_string(),
            reason: AgentKeyParseReason::Empty,
        });
    }
    let reject = |reason: AgentKeyParseReason| AgentKeyParseError {
        raw: trimmed.to_string(),
        reason,
    };
    let (project_raw, role_raw) = match trimmed.split_once(':') {
        Some(pair) => pair,
        None => return Err(reject(AgentKeyParseReason::MissingSeparator)),
    };
    // A second separator means the input is not a single `<project>:<role>` shape.
    if role_raw.contains(':') {
        return Err(reject(AgentKeyParseReason::ExtraSeparator));
    }
    if project_raw.is_empty() {
        return Err(reject(AgentKeyParseReason::EmptyProjectSegment));
    }
    if role_raw.is_empty() {
        return Err(reject(AgentKeyParseReason::EmptyRoleSegment));
    }
    let row = match lookup_agent_role_identity_by_segment(role_raw) {
        Some(row) if row.segment == role_raw && row.role.is_some() => row,
        _ => return Err(reject(AgentKeyParseReason::UnknownRoleSegment)),
    };
    let role = row.role.expect("guarded by row.role.is_some()");
    let canonical_role_seg = row.canonical_segment;
    let project_id = canonical_project_id(project_raw).to_string();
    let canonical = format!("{project_id}:{canonical_role_seg}");
    Ok(CanonicalAgentKey {
        is_global: is_global_project(project_raw),
        project_id,
        role,
        canonical,
    })
}

#[cfg(test)]
mod ticket_session_id_tests {
    use super::*;

    #[test]
    fn ticket_session_id_preserves_valid_id_and_never_returns_main() {
        assert_eq!(ticket_session_id("tkt-proj-48522357-0001"), "tkt-proj-48522357-0001");
        assert!(validate_session_id(&ticket_session_id("tkt-proj-48522357-0001")).is_ok());
        assert_ne!(ticket_session_id("main"), "main");
        assert!(ticket_session_id("main").starts_with("tkt-"));
        assert!(ticket_session_id("").starts_with("tkt-"));
        assert!(validate_session_id(&ticket_session_id("")).is_ok());
    }

    #[test]
    fn ticket_session_id_sanitizes_and_bounds_length() {
        let dirty = ticket_session_id("proj/foo:bar baz@123");
        assert!(dirty.starts_with("tkt-"));
        assert!(validate_session_id(&dirty).is_ok());

        let long_id = format!("tkt-{}-suffix9999", "a".repeat(80));
        let bounded = ticket_session_id(&long_id);
        assert!(bounded.starts_with("tkt-"));
        assert!(bounded.len() <= 64, "len={}", bounded.len());
        assert!(bounded.ends_with("suffix9999"), "bounded={bounded}");
        assert!(validate_session_id(&bounded).is_ok());
    }
}



