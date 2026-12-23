use crate::fsm::{self, ApprovalRouteTarget, ApprovalTrigger, TaskOp, TaskOpContext};
use ha_types::{CanonicalAgentKey, ChatSlashCommandKind, KernelError, TaskSnapshot};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteTaskActionMode {
    Amend,
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteTaskActionRule {
    pub action: &'static str,
    pub mode: RouteTaskActionMode,
}

// @table:decisions object=IntakeRouteTaskAction module=intake_op
pub const ROUTE_TASK_ACTION_TABLE: &[RouteTaskActionRule] = &[
    RouteTaskActionRule {
        action: "amend",
        mode: RouteTaskActionMode::Amend,
    },
    RouteTaskActionRule {
        action: "steer",
        mode: RouteTaskActionMode::Steer,
    },
];

pub fn parse_route_task_action(raw: &str) -> Option<RouteTaskActionMode> {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(ROUTE_TASK_ACTION_TABLE, |r| {
        r.action.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .flatten()
    .map(|r| r.mode)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatInputModeKind {
    DefaultBusy,
    ExplicitSteer,
    ExplicitQueue,
    UnknownRaw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatInputModeTokenRule {
    pub token: &'static str,
    pub kind: ChatInputModeKind,
}

// @table:decisions object=ChatInputModeToken module=intake_op
pub const CHAT_INPUT_MODE_TOKEN_TABLE: &[ChatInputModeTokenRule] = &[
    ChatInputModeTokenRule {
        token: "",
        kind: ChatInputModeKind::DefaultBusy,
    },
    ChatInputModeTokenRule {
        token: "auto",
        kind: ChatInputModeKind::DefaultBusy,
    },
    ChatInputModeTokenRule {
        token: "classify",
        kind: ChatInputModeKind::DefaultBusy,
    },
    ChatInputModeTokenRule {
        token: "flush",
        kind: ChatInputModeKind::DefaultBusy,
    },
    ChatInputModeTokenRule {
        token: "steer",
        kind: ChatInputModeKind::ExplicitSteer,
    },
    ChatInputModeTokenRule {
        token: "queue",
        kind: ChatInputModeKind::ExplicitQueue,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveChatModeAction {
    PassThroughRaw,
    ForceSteer,
    ForceQueue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveChatModeRule {
    pub is_replay_cutoff: Option<bool>,
    pub is_fake_provider: Option<bool>,
    pub input_kind: Option<ChatInputModeKind>,
    pub default_busy_mode: Option<ha_types::BusyInputMode>,
    pub action: EffectiveChatModeAction,
}

// @table:decisions object=ChatEffectiveMode module=intake_op
pub const EFFECTIVE_CHAT_MODE_TABLE: &[EffectiveChatModeRule] = &[
    EffectiveChatModeRule {
        is_replay_cutoff: Some(true),
        is_fake_provider: None,
        input_kind: None,
        default_busy_mode: None,
        action: EffectiveChatModeAction::PassThroughRaw,
    },
    EffectiveChatModeRule {
        is_replay_cutoff: Some(false),
        is_fake_provider: Some(true),
        input_kind: None,
        default_busy_mode: None,
        action: EffectiveChatModeAction::PassThroughRaw,
    },
    EffectiveChatModeRule {
        is_replay_cutoff: Some(false),
        is_fake_provider: Some(false),
        input_kind: Some(ChatInputModeKind::ExplicitSteer),
        default_busy_mode: None,
        action: EffectiveChatModeAction::ForceSteer,
    },
    EffectiveChatModeRule {
        is_replay_cutoff: Some(false),
        is_fake_provider: Some(false),
        input_kind: Some(ChatInputModeKind::ExplicitQueue),
        default_busy_mode: None,
        action: EffectiveChatModeAction::ForceQueue,
    },
    EffectiveChatModeRule {
        is_replay_cutoff: Some(false),
        is_fake_provider: Some(false),
        input_kind: Some(ChatInputModeKind::DefaultBusy),
        default_busy_mode: Some(ha_types::BusyInputMode::Steer),
        action: EffectiveChatModeAction::ForceSteer,
    },
    EffectiveChatModeRule {
        is_replay_cutoff: Some(false),
        is_fake_provider: Some(false),
        input_kind: Some(ChatInputModeKind::DefaultBusy),
        default_busy_mode: Some(ha_types::BusyInputMode::Queue),
        action: EffectiveChatModeAction::ForceQueue,
    },
    EffectiveChatModeRule {
        is_replay_cutoff: Some(false),
        is_fake_provider: Some(false),
        input_kind: Some(ChatInputModeKind::UnknownRaw),
        default_busy_mode: None,
        action: EffectiveChatModeAction::PassThroughRaw,
    },
];

pub fn resolve_effective_chat_mode(
    raw_mode: Option<&str>,
    is_replay_cutoff: bool,
    is_fake_provider: bool,
    default_busy_mode: ha_types::BusyInputMode,
) -> Option<String> {
    let trimmed = raw_mode.map(str::trim).unwrap_or("");
    let input_kind = appsdk_table_engine::find_rule(CHAT_INPUT_MODE_TOKEN_TABLE, |r| {
        r.token.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .flatten()
    .map(|r| r.kind)
    .unwrap_or(ChatInputModeKind::UnknownRaw);
    let action = appsdk_table_engine::find_rule(EFFECTIVE_CHAT_MODE_TABLE, |r| {
        r.is_replay_cutoff.is_none_or(|v| v == is_replay_cutoff)
            && r.is_fake_provider.is_none_or(|v| v == is_fake_provider)
            && r.input_kind.is_none_or(|v| v == input_kind)
            && r.default_busy_mode.is_none_or(|v| v == default_busy_mode)
    })
    .ok()
    .flatten()
    .map(|r| r.action)
    .unwrap_or(EffectiveChatModeAction::PassThroughRaw);
    match action {
        EffectiveChatModeAction::ForceSteer => Some("steer".to_string()),
        EffectiveChatModeAction::ForceQueue => Some("queue".to_string()),
        EffectiveChatModeAction::PassThroughRaw => raw_mode.map(ToString::to_string),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExplicitIntakeDecision {
    Answer {
        answer: String,
    },
    RouteProject {
        #[serde(rename = "projectId")]
        project_id: String,
        directive: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RouteTask {
        #[serde(rename = "taskId")]
        task_id: String,
        action: String,
        directive: String,
    },
    Dispatch {
        title: String,
        directive: String,
        #[serde(default, rename = "targetAgentKey", skip_serializing_if = "Option::is_none")]
        target_agent_key: Option<String>,
    },
    Relay {
        #[serde(rename = "ask.user")]
        args: std::collections::BTreeMap<String, serde_json::Value>,
    },
    #[serde(skip)]
    Rejected(IntakeFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntakeFailure {
    Endpoint,
    Upstream,
    InvalidDecision,
    Forbidden,
    InvalidAgent,
    InvalidMode,
}

struct IntakeFailureMessageRule {
    reason: IntakeFailure,
    message: &'static str,
}

// @table:decisions object=IntakeFailureMessageRule module=intake_op
const INTAKE_FAILURE_MESSAGE_TABLE: &[IntakeFailureMessageRule] = &[
    IntakeFailureMessageRule { reason: IntakeFailure::Endpoint, message: "无法连接模型，请检查模型配置。" },
    IntakeFailureMessageRule { reason: IntakeFailure::Upstream, message: "模型请求失败，请稍后重试。" },
    IntakeFailureMessageRule {
        reason: IntakeFailure::InvalidDecision,
        message: "模型未返回有效的处理决定，请重试。",
    },
    IntakeFailureMessageRule { reason: IntakeFailure::Forbidden, message: "当前对话无法处理该目标或操作。" },
    IntakeFailureMessageRule {
        reason: IntakeFailure::InvalidAgent,
        message: "角色入口红线：请向全局协调员或项目显式助手发送消息。",
    },
    IntakeFailureMessageRule { reason: IntakeFailure::InvalidMode, message: "不支持该消息发送方式。" },
];

pub fn intake_failure_message(reason: IntakeFailure) -> &'static str {
    appsdk_table_engine::find_rule(INTAKE_FAILURE_MESSAGE_TABLE, |rule| rule.reason == reason)
        .expect("INTAKE_FAILURE_MESSAGE_TABLE reasons must be unique")
        .expect("INTAKE_FAILURE_MESSAGE_TABLE covers every intake failure")
        .message
}

impl From<IntakeFailure> for KernelError {
    fn from(reason: IntakeFailure) -> Self {
        Self::Invalid(intake_failure_message(reason).into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IntakeParseResult {
    #[serde(flatten)]
    pub decision: ExplicitIntakeDecision,
    #[serde(default, rename = "sessionTitle", alias = "projectTitle")]
    pub session_title: Option<String>,
}

fn valid_field(text: &str) -> bool {
    const LEGACY_MARKERS: &[&str] = &[
        "<tool_call",
        "<function_call",
        "<tool_use",
        "file.read(",
        "file.write(",
        "file.edit(",
        "shell(",
    ];
    let compact: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'))
        .collect();
    let lower = compact.to_ascii_lowercase();
    !lower.is_empty()
        && !LEGACY_MARKERS.iter().any(|pattern| lower.contains(pattern))
        && !lower.match_indices('(').any(|(index, _)| {
            let prefix = &lower[..index];
            appsdk_table_engine::decide(&(ha_config::OPERATION_CONTRACT_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let op = *__r; {
                prefix.ends_with(op.name) || op.aliases.iter().any(|alias| prefix.ends_with(alias))
            } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
            .is_some()
        })
}

/// Derives a clean default workspace display name from its local directory path (`cwd`).
pub fn default_workspace_name_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_end_matches(['/', '\\']);
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| "workspace".to_string())
}

/// Pure sanitizer for structured requirement titles supplied by Interaction Agents (`task.set_title`).
/// Strips leading markdown headings/emphasis/bullets and quotes, collapses whitespace/newlines,
/// enforces length <= 60 chars, and rejects empty or placeholder strings.
pub fn sanitize_requirement_title(raw: &str) -> Result<String, String> {
    let collapsed: String = raw
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let stripped = collapsed
        .trim()
        .trim_start_matches(['#', '-', '*', '>', '`', ' ', '•', '·'])
        .trim_end_matches(['`', ' ', '*', '：', ':'])
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '「' | '」' | '【' | '】'))
        .trim();
    if stripped.is_empty() || stripped == ha_types::PENDING_REQUIREMENT_TITLE || stripped == "新任务" {
        return Err("需求标题不能为空，且不能使用占位符或纯 Markdown 符号；请传简洁纯文本标题（8-24字）。".to_string());
    }
    if !valid_field(stripped) {
        return Err("需求标题包含非法工具调用或控制标记，请改用纯文本语义标题。".to_string());
    }
    let clean: String = stripped.chars().take(60).collect();
    Ok(clean)
}

/// Pure operator that normalizes a concise auto-generated project title from
/// an explicit model `sessionTitle`, a checkpoint title/summary, or the user request.
pub fn derive_auto_project_name(
    preferred_title: Option<&str>,
    checkpoint_title: Option<&str>,
    fallback_input: &str,
) -> Option<String> {
    let pick = |raw: &str| -> Option<String> {
        let cleaned: String = raw
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches(['#', '-', '*', '>', '`', ' '])
            .trim_end_matches(['`', ' ', '。', '.', '!', '！', '?', '？'])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if cleaned.is_empty() || cleaned == "新项目" || cleaned == "已完成" {
            return None;
        }
        let max_chars = 18usize;
        let truncated: String = cleaned.chars().take(max_chars).collect();
        if cleaned.chars().count() > max_chars {
            Some(format!("{truncated}…"))
        } else {
            Some(truncated)
        }
    };
    preferred_title
        .and_then(pick)
        .or_else(|| checkpoint_title.and_then(pick))
        .or_else(|| pick(fallback_input))
}

fn extract_single_fenced_block(raw: &str) -> Option<&str> {
    let mut blocks = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find("```") {
        let after_ticks = &rest[start + 3..];
        let body_start = after_ticks.find('\n').map(|i| i + 1).unwrap_or(0);
        let body_and_tail = &after_ticks[body_start..];
        let end = body_and_tail.find("```")?;
        let block = body_and_tail[..end].trim();
        if !block.is_empty() {
            blocks.push(block);
        }
        rest = &body_and_tail[end + 3..];
    }
    (blocks.len() == 1).then(|| blocks[0])
}

/// Consume exactly one decision. A single Markdown fence is allowed by the replay contract.
pub fn parse_intake_result(raw: &str, _original: &str) -> IntakeParseResult {
    let raw = raw.trim();
    let candidate = extract_single_fenced_block(raw).unwrap_or(raw).trim();
    let rejected = IntakeParseResult {
        decision: ExplicitIntakeDecision::Rejected(IntakeFailure::InvalidDecision),
        session_title: None,
    };
    let Ok(parsed) = serde_json::from_str::<IntakeParseResult>(candidate) else {
        return rejected;
    };
    use ExplicitIntakeDecision::*;
    let valid = match &parsed.decision {
        Answer { answer } => valid_field(answer),
        Dispatch {
            title,
            directive,
            target_agent_key,
        } => {
            valid_field(title)
                && valid_field(directive)
                && target_agent_key.as_deref().is_none_or(valid_field)
        }
        RouteProject {
            project_id,
            directive,
            reason,
        } => valid_field(project_id) && valid_field(directive) && reason.as_deref().is_none_or(valid_field),
        RouteTask {
            task_id,
            action,
            directive,
        } => {
            valid_field(task_id)
                && parse_route_task_action(action).is_some()
                && valid_field(directive)
        }
        Relay { args } => relay_valid(args),
        Rejected(_) => false,
    };
    if valid && parsed.session_title.as_deref().is_none_or(valid_field) {
        parsed
    } else {
        rejected
    }
}

fn relay_valid(args: &std::collections::BTreeMap<String, serde_json::Value>) -> bool {
    let Some(contract) = ha_config::lookup_op_contract("ask.user") else {
        return false;
    };
    args.keys()
        .all(|key| contract.params.iter().any(|p| p.name == key))
        && args
            .get("question")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_field)
        && args
            .get("options")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| (2..=4).contains(&items.len()))
        && args.values().all(|v| match v {
            serde_json::Value::String(s) => valid_field(s),
            serde_json::Value::Array(items) => items.iter().all(|v| v.as_str().is_some_and(valid_field)),
            serde_json::Value::Bool(_) => true,
            _ => false,
        })
        && ha_config::validate_kernel_tool_args("ask.user", args).is_ok()
        && crate::escalation_op::validate_and_format_human_approval_brief(args).is_ok()
}

pub fn chat_agent(key: &str) -> Result<CanonicalAgentKey, IntakeFailure> {
    let agent = ha_types::parse_canonical_agent_key(key).map_err(|_| IntakeFailure::InvalidAgent)?;
    // Chat-surface admission and global-CEO scoping come from SWARM_ROLE_POLICY_TABLE.
    fsm::is_chat_surface_allowed(agent.role, agent.is_global)
        .then_some(agent)
        .ok_or(IntakeFailure::InvalidAgent)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRoute {
    Classify,
    Queue,
    Steer,
}

struct ModeRule {
    state: &'static str,
    fact: bool,
    op: ChatRoute,
}

// @table:decisions object=ChatMode module=intake
const CHAT_MODES: &[ModeRule] = &[
    ModeRule {
        state: "",
        fact: false,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "",
        fact: true,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "classify",
        fact: false,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "classify",
        fact: true,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "auto",
        fact: false,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "auto",
        fact: true,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "steer",
        fact: false,
        op: ChatRoute::Steer,
    },
    ModeRule {
        state: "steer",
        fact: true,
        op: ChatRoute::Steer,
    },
    ModeRule {
        state: "queue",
        fact: false,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "queue",
        fact: true,
        op: ChatRoute::Queue,
    },
    ModeRule {
        state: "flush",
        fact: false,
        op: ChatRoute::Classify,
    },
    ModeRule {
        state: "flush",
        fact: true,
        op: ChatRoute::Classify,
    },
];

pub fn chat_route(mode: Option<&str>, busy: bool) -> Result<ChatRoute, IntakeFailure> {
    let key = mode.unwrap_or_default().trim();
    appsdk_table_engine::find_rule(CHAT_MODES, |row| row.state.eq_ignore_ascii_case(key) && row.fact == busy)
        .map_err(|_| IntakeFailure::InvalidMode)?.map(|row| row.op).ok_or(IntakeFailure::InvalidMode)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserFifoAckPhase {
    PreDispatchCheck,
    PostDispatchVerify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserFifoAckFacts {
    pub phase: UserFifoAckPhase,
    /// True when a matching target task journal recorded `deliveryEventId` in `consumed_delivery_ids`.
    pub has_task_journal_receipt: bool,
    /// True when that matched target task still has an unresolved `pending_approval`.
    pub target_task_has_pending_approval: bool,
    /// True when the agent's chat journal recorded `deliveryEventId`.
    pub has_chat_receipt: bool,
    /// True when that chat journal entry carries a non-empty `taskId`.
    pub chat_receipt_bound_to_task: bool,
    /// True when the queued FIFO prompt targets a specific `task_id`.
    pub queued_targets_specific_task: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserFifoAckAction {
    /// Pre-dispatch: item was already durably delivered (e.g. before crash/restart); ACK without re-sending.
    AckAlreadyDelivered,
    /// Pre-dispatch: item is not yet durably settled; dispatch now (including idempotent replay of unfinished approval).
    DispatchNow,
    /// Post-dispatch: durable target receipt confirmed and approval lifecycle settled; ACK atomically.
    AckCommitted,
    /// Post-dispatch: target receipt missing, approval still pending, or chat-only projection for a task; retain un-acked.
    RetainUnacked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserFifoAckRule {
    pub phase: Option<UserFifoAckPhase>,
    pub has_task_journal_receipt: Option<bool>,
    pub target_task_has_pending_approval: Option<bool>,
    pub has_chat_receipt: Option<bool>,
    pub chat_receipt_bound_to_task: Option<bool>,
    pub queued_targets_specific_task: Option<bool>,
    pub action: UserFifoAckAction,
}

// @table:decisions object=UserFifoAck module=intake_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Shared across `PreDispatchCheck` (restart replay / dedup) and `PostDispatchVerify` (atomic ACK gate).
pub const USER_FIFO_ACK_TABLE: &[UserFifoAckRule] = &[
    // --- PreDispatchCheck ---
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PreDispatchCheck),
        has_task_journal_receipt: Some(true),
        target_task_has_pending_approval: Some(false),
        has_chat_receipt: None,
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: None,
        action: UserFifoAckAction::AckAlreadyDelivered,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PreDispatchCheck),
        has_task_journal_receipt: Some(true),
        target_task_has_pending_approval: Some(true),
        has_chat_receipt: None,
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: None,
        action: UserFifoAckAction::DispatchNow,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PreDispatchCheck),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(true),
        chat_receipt_bound_to_task: Some(false),
        queued_targets_specific_task: Some(false),
        action: UserFifoAckAction::AckAlreadyDelivered,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PreDispatchCheck),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(true),
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: Some(true),
        action: UserFifoAckAction::DispatchNow,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PreDispatchCheck),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(true),
        chat_receipt_bound_to_task: Some(true),
        queued_targets_specific_task: Some(false),
        action: UserFifoAckAction::DispatchNow,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PreDispatchCheck),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(false),
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: None,
        action: UserFifoAckAction::DispatchNow,
    },
    // --- PostDispatchVerify ---
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PostDispatchVerify),
        has_task_journal_receipt: Some(true),
        target_task_has_pending_approval: Some(false),
        has_chat_receipt: None,
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: None,
        action: UserFifoAckAction::AckCommitted,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PostDispatchVerify),
        has_task_journal_receipt: Some(true),
        target_task_has_pending_approval: Some(true),
        has_chat_receipt: None,
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: None,
        action: UserFifoAckAction::RetainUnacked,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PostDispatchVerify),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(true),
        chat_receipt_bound_to_task: Some(false),
        queued_targets_specific_task: Some(false),
        action: UserFifoAckAction::AckCommitted,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PostDispatchVerify),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(true),
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: Some(true),
        action: UserFifoAckAction::RetainUnacked,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PostDispatchVerify),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(true),
        chat_receipt_bound_to_task: Some(true),
        queued_targets_specific_task: Some(false),
        action: UserFifoAckAction::RetainUnacked,
    },
    UserFifoAckRule {
        phase: Some(UserFifoAckPhase::PostDispatchVerify),
        has_task_journal_receipt: Some(false),
        target_task_has_pending_approval: None,
        has_chat_receipt: Some(false),
        chat_receipt_bound_to_task: None,
        queued_targets_specific_task: None,
        action: UserFifoAckAction::RetainUnacked,
    },
];

/// Evaluates `USER_FIFO_ACK_TABLE` via `appsdk_table_engine::find_rule` (`Mode::Unique`).
pub fn evaluate_user_fifo_ack(facts: UserFifoAckFacts) -> Result<UserFifoAckAction, String> {
    let m_phase = |opt: Option<UserFifoAckPhase>, actual: UserFifoAckPhase| {
        opt.is_none_or(|v| v == actual)
    };
    let m_bool = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(USER_FIFO_ACK_TABLE, |r| {
        m_phase(r.phase, facts.phase)
            && m_bool(r.has_task_journal_receipt, facts.has_task_journal_receipt)
            && m_bool(
                r.target_task_has_pending_approval,
                facts.target_task_has_pending_approval,
            )
            && m_bool(r.has_chat_receipt, facts.has_chat_receipt)
            && m_bool(r.chat_receipt_bound_to_task, facts.chat_receipt_bound_to_task)
            && m_bool(
                r.queued_targets_specific_task,
                facts.queued_targets_specific_task,
            )
    })
    .map_err(|code| format!("USER_FIFO_ACK_TABLE conflict ({code})"))?
    .ok_or_else(|| "USER_FIFO_ACK_TABLE no matching row".to_string())?;
    Ok(row.action)
}

pub fn can_steer(agent: &CanonicalAgentKey, task: &TaskSnapshot) -> bool {
    task.agent_key.as_deref() == Some(agent.canonical.as_str())
        && fsm::evaluate_task_transition(task, TaskOp::Steer, &TaskOpContext::default()).is_ok()
}

pub fn allow_project_route(
    agent: &CanonicalAgentKey,
    project: &str,
    registered: bool,
) -> Result<(), IntakeFailure> {
    const PROJECT_ROUTES: &[(bool, bool, bool)] = &[(true, false, true)];
    let facts = (registered, ha_types::is_global_project(project),
        fsm::lookup_scope_visibility(agent.role).can_route_cross_project);
    appsdk_table_engine::authorize(PROJECT_ROUTES, |row| *row == facts, |_| true, "forbidden", |_| Ok(()))
        .map(|_| ()).map_err(|_| IntakeFailure::Forbidden)
}

/// Admission uses the role policy and task FSM, never a model-supplied permission.
pub fn authorize_intake(
    agent: &CanonicalAgentKey,
    decision: &ExplicitIntakeDecision,
    task: Option<&TaskSnapshot>,
    registered_project: bool,
    active_ceo: bool,
) -> Result<(), IntakeFailure> {
    use ExplicitIntakeDecision::*;
    let allowed = match decision {
        Answer { .. } => true,
        Rejected(reason) => return Err(*reason),
        Dispatch { target_agent_key, .. } => target_agent_key
            .as_deref()
            .is_none_or(|key| key == agent.canonical),
        RouteProject { project_id, .. } => return allow_project_route(agent, project_id, registered_project),
        RouteTask { task_id, .. } => task.is_some_and(|t| t.task_id == *task_id && can_steer(agent, t)),
        Relay { .. } => {
            fsm::resolve_escalation_route(agent.role, ApprovalTrigger::AskUser)
                == (ApprovalRouteTarget::Human, true)
                && fsm::resolve_turn_tool_policy(&fsm::TurnToolPolicyInput {
                    role: agent.role,
                    subagent_role: None,
                    is_design_agent: false,
                    write_scope: &[],
                    is_active_ceo_node: active_ceo,
            project_has_inflight_execution: false,
                })
                .allow_ask_user
        }
    };
    allowed.then_some(()).ok_or(IntakeFailure::Forbidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steer_route_task_and_fenced_json() {
        let raw = "```json\n{\"kind\":\"route_task\",\"taskId\":\"task-123\",\"action\":\"steer\",\"directive\":\"审计算子化进度\"}\n```";
        let dec = parse_intake_result(raw, "fallback").decision;
        assert_eq!(
            dec,
            ExplicitIntakeDecision::RouteTask {
                task_id: "task-123".into(),
                action: "steer".into(),
                directive: "审计算子化进度".into(),
            }
        );

        let wrapped = "好的，马上处理\n```json\n{\"kind\":\"dispatch\",\"title\":\"无头测试修正\",\"directive\":\"强制改为无头模式\",\"sessionTitle\":\"无头测试修正\"}\n```";
        let wrapped_res = parse_intake_result(wrapped, "fallback");
        assert!(matches!(
            wrapped_res.decision,
            ExplicitIntakeDecision::Dispatch { .. }
        ));
    }

    #[test]
    fn extracts_session_title_and_derives_cwd_workspace_name() {
        assert_eq!(
            default_workspace_name_from_cwd("/Users/fanzhang/code/humanagent/"),
            "humanagent"
        );
        let parsed = parse_intake_result(
            r#"{"kind":"answer","answer":"ok","sessionTitle":"修复工作区弹窗与自动命名"}"#,
            "fallback",
        );
        assert_eq!(parsed.session_title.as_deref(), Some("修复工作区弹窗与自动命名"));
        assert_eq!(
            derive_auto_project_name(parsed.session_title.as_deref(), None, "fallback").as_deref(),
            Some("修复工作区弹窗与自动命名")
        );
    }

    #[test]
    fn chat_route_table_classifies_default_and_classify_while_preserving_explicit_steer_and_queue() {
        assert_eq!(chat_route(None, false).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(None, true).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some(""), true).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("classify"), false).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("classify"), true).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("auto"), false).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("auto"), true).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("steer"), false).unwrap(), ChatRoute::Steer);
        assert_eq!(chat_route(Some("steer"), true).unwrap(), ChatRoute::Steer);
        assert_eq!(chat_route(Some("queue"), false).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("queue"), true).unwrap(), ChatRoute::Queue);
        assert_eq!(chat_route(Some("flush"), false).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("flush"), true).unwrap(), ChatRoute::Classify);
        assert_eq!(chat_route(Some("unknown"), true), Err(IntakeFailure::InvalidMode));
    }

    #[test]
    fn sanitize_requirement_title_strips_markdown_and_rejects_placeholder() {
        assert_eq!(
            sanitize_requirement_title("## **统一会话输入块与语义命名** ").unwrap(),
            "统一会话输入块与语义命名"
        );
        assert_eq!(
            sanitize_requirement_title("「排查实时进度刷新卡住」\n补充说明").unwrap(),
            "排查实时进度刷新卡住」 补充说明"
        );
        assert!(sanitize_requirement_title("** ：**").is_err());
        assert!(sanitize_requirement_title("   ").is_err());
        assert!(sanitize_requirement_title(ha_types::PENDING_REQUIREMENT_TITLE).is_err());
        assert!(sanitize_requirement_title("shell(ls)").is_err());
    }

    #[test]
    fn malformed_decisions_cannot_authorize_an_answer_or_execution() {
        for raw in [
            r#"prefix {"kind":"answer","answer":"ok"}"#,
            r#"{"kind":"answer","answer":" "}"#,
            r#"{"kind":"answer","answer":"ok","answer":"other"}"#,
            r#"{"kind":"answer","answer":"ok","error":"hidden"}"#,
            r#"{"kind":"answer","answer":"ok","targetAgentKey":"other:implicit"}"#,
            r#"{"kind":"dispatch","title":"x","directive":"go","answer":"shell()"}"#,
            r#"{"kind":"dispatch","title":"x","directive":"<tool_call>"}"#,
            r#"{"kind":"route_task","taskId":"t","action":"close","directive":"x"}"#,
            r#"{"kind":"answer","answer":"ok","sessionTitle":"shell(cmd)"}"#,
            r#"{"kind":"answer","answer":"read_file (path)"}"#,
        ] {
            let decision = parse_intake_result(raw, "original").decision;
            assert!(
                !matches!(
                    decision,
                    ExplicitIntakeDecision::Answer { .. }
                        | ExplicitIntakeDecision::Dispatch { .. }
                        | ExplicitIntakeDecision::RouteTask { .. }
                ),
                "{raw}"
            );
        }
    }

    #[test]
    fn valid_decisions_keep_their_explicit_action() {
        assert_eq!(
            parse_intake_result(r#"{"kind":"answer","answer":"ok"}"#, "").decision,
            ExplicitIntakeDecision::Answer { answer: "ok".into() }
        );
        let relay = r#"{"question":"q","approvalItem":"a","background":"b","doneSoFar":"c","blocker":"d","whyHumanRequired":"e","whyAgentCannotDo":"f","options":["x","y"]}"#;
        let request = parse_intake_result(&format!(r#"{{"kind":"relay","ask.user":{relay}}}"#), "").decision;
        assert_eq!(
            request,
            ExplicitIntakeDecision::Relay {
                args: serde_json::from_str(relay).unwrap()
            }
        );
        let agent = chat_agent("local:explicit").unwrap();
        assert!(authorize_intake(&agent, &request, None, false, true).is_ok());
        assert_eq!(
            authorize_intake(&agent, &request, None, false, false),
            Err(IntakeFailure::Forbidden)
        );
    }

    #[test]
    fn user_fifo_ack_table_covers_all_combinations_uniquely() {
        for phase in [
            UserFifoAckPhase::PreDispatchCheck,
            UserFifoAckPhase::PostDispatchVerify,
        ] {
            for has_task_journal_receipt in [false, true] {
                for target_task_has_pending_approval in [false, true] {
                    for has_chat_receipt in [false, true] {
                        for chat_receipt_bound_to_task in [false, true] {
                            for queued_targets_specific_task in [false, true] {
                                let action = evaluate_user_fifo_ack(UserFifoAckFacts {
                                    phase,
                                    has_task_journal_receipt,
                                    target_task_has_pending_approval,
                                    has_chat_receipt,
                                    chat_receipt_bound_to_task,
                                    queued_targets_specific_task,
                                })
                                .expect("USER_FIFO_ACK_TABLE must match every combination uniquely");
                                let settled = (has_task_journal_receipt
                                    && !target_task_has_pending_approval)
                                    || (!has_task_journal_receipt
                                        && has_chat_receipt
                                        && !queued_targets_specific_task
                                        && !chat_receipt_bound_to_task);
                                match (phase, settled) {
                                    (UserFifoAckPhase::PreDispatchCheck, true) => {
                                        assert_eq!(action, UserFifoAckAction::AckAlreadyDelivered);
                                    }
                                    (UserFifoAckPhase::PreDispatchCheck, false) => {
                                        assert_eq!(action, UserFifoAckAction::DispatchNow);
                                    }
                                    (UserFifoAckPhase::PostDispatchVerify, true) => {
                                        assert_eq!(action, UserFifoAckAction::AckCommitted);
                                    }
                                    (UserFifoAckPhase::PostDispatchVerify, false) => {
                                        assert_eq!(action, UserFifoAckAction::RetainUnacked);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn session_slash_command_table_parses_only_declared_commands() {
        let compact = parse_session_slash_command("/compact").unwrap();
        assert_eq!(compact.kind, SessionSlashCommandKind::Compact);
        assert_eq!(compact.command, "compact");
        assert!(compact.args.is_empty());

        let compact_focus = parse_session_slash_command("  /compact   聚焦表化审计结论 ").unwrap();
        assert_eq!(compact_focus.kind, SessionSlashCommandKind::Compact);
        assert_eq!(compact_focus.args, "聚焦表化审计结论");

        let clear = parse_session_slash_command("/CLEAR").unwrap();
        assert_eq!(clear.kind, SessionSlashCommandKind::Clear);
        assert_eq!(clear.command, "clear");

        let new_cmd = parse_session_slash_command("/new   重跑验收 ").unwrap();
        assert_eq!(new_cmd.kind, SessionSlashCommandKind::New);
        assert_eq!(new_cmd.command, "new");
        assert_eq!(new_cmd.args, "重跑验收");

        assert!(parse_session_slash_command("/Volumes/extension/code/humanagent").is_none());
        assert!(parse_session_slash_command("/Users/fanzhang/.humanagent").is_none());
        assert!(parse_session_slash_command("请帮我执行 /clear").is_none());
        assert!(parse_session_slash_command("/unknown arg").is_none());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSlashCommandKind {
    Compact,
    Clear,
    New,
    Side,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSessionSlashCommand {
    pub kind: SessionSlashCommandKind,
    pub command: &'static str,
    pub args: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSlashCommandRule {
    pub literal: &'static str,
    pub command: &'static str,
    pub kind: SessionSlashCommandKind,
    #[serde(skip_serializing)]
    pub chat_kind: ChatSlashCommandKind,
    pub description: &'static str,
}

/// @table:decisions module=intake object=SessionSlashCommand
pub const SESSION_SLASH_COMMAND_TABLE: &[SessionSlashCommandRule] = &[
    SessionSlashCommandRule {
        literal: "/compact",
        command: "compact",
        kind: SessionSlashCommandKind::Compact,
        chat_kind: ChatSlashCommandKind::Compact,
        description: "手动压缩当前会话记忆与上下文窗口",
    },
    SessionSlashCommandRule {
        literal: "/clear",
        command: "clear",
        kind: SessionSlashCommandKind::Clear,
        chat_kind: ChatSlashCommandKind::Clear,
        description: "清空当前会话显示与活跃上下文",
    },
    SessionSlashCommandRule {
        literal: "/new",
        command: "new",
        kind: SessionSlashCommandKind::New,
        chat_kind: ChatSlashCommandKind::New,
        description: "开启新会话（项目角色保留旧会话；CEO 归档并重置当前会话）",
    },
    SessionSlashCommandRule {
        literal: "/side",
        command: "side",
        kind: SessionSlashCommandKind::Side,
        chat_kind: ChatSlashCommandKind::Side,
        description: "在 CEO 下开启独立子会话（主会话保留不变）",
    },
];

pub fn session_slash_command_rule_for_session(
    kind: SessionSlashCommandKind,
) -> &'static SessionSlashCommandRule {
    appsdk_table_engine::find_rule(SESSION_SLASH_COMMAND_TABLE, |rule| rule.kind == kind)
        .expect("SESSION_SLASH_COMMAND_TABLE session kinds must be unique")
        .expect("SESSION_SLASH_COMMAND_TABLE covers every session slash command kind")
}

pub fn session_slash_command_rule_for_chat(
    kind: ChatSlashCommandKind,
) -> &'static SessionSlashCommandRule {
    appsdk_table_engine::find_rule(SESSION_SLASH_COMMAND_TABLE, |rule| rule.chat_kind == kind)
        .expect("SESSION_SLASH_COMMAND_TABLE chat kinds must be unique")
        .expect("SESSION_SLASH_COMMAND_TABLE covers every chat slash command kind")
}

pub fn parse_session_slash_command(input: &str) -> Option<ParsedSessionSlashCommand> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let token = &trimmed[..split_idx];
    // Never mistake multi-segment Unix filesystem paths (`/Volumes/...`) for slash commands.
    if token[1..].contains('/') {
        return None;
    }
    let token_lower = token.to_ascii_lowercase();
    let rule = appsdk_table_engine::find_rule(SESSION_SLASH_COMMAND_TABLE, |r| {
        r.literal == token_lower
    }).expect("unique table rule")?;
    let args = trimmed[split_idx..].trim().to_string();
    Some(ParsedSessionSlashCommand {
        kind: rule.kind,
        command: rule.command,
        args,
    })
}
