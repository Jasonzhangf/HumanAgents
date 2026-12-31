use crate::fsm::{self, ApprovalRouteTarget, ApprovalTrigger, TaskOp, TaskOpContext};
use ha_types::{CanonicalAgentKey, ChatSlashCommandKind, KernelError, TaskSnapshot};
use serde::{Deserialize, Serialize};
use pipeline_runtime::operators::lut;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteTaskActionMode {
    Amend,
    Steer,
}

// @table:decisions object=IntakeRouteTaskAction module=intake_op
pub const ROUTE_TASK_ACTION_TABLE: &[(&'static str, RouteTaskActionMode)] = &[
    ("amend", RouteTaskActionMode::Amend),
    ("steer", RouteTaskActionMode::Steer),
];

pub fn parse_route_task_action(raw: &str) -> Option<RouteTaskActionMode> {
    let trimmed = raw.trim();
    lut::lookup_unique(ROUTE_TASK_ACTION_TABLE, |(action, _)| {
        action.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .map(|(_, mode)| *mode)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatInputModeKind {
    DefaultBusy,
    ExplicitSteer,
    ExplicitQueue,
    UnknownRaw,
}

// @table:decisions object=ChatInputModeToken module=intake_op
pub const CHAT_INPUT_MODE_TOKEN_TABLE: &[(&'static str, ChatInputModeKind)] = &[
    ("", ChatInputModeKind::DefaultBusy),
    ("auto", ChatInputModeKind::DefaultBusy),
    ("classify", ChatInputModeKind::DefaultBusy),
    ("flush", ChatInputModeKind::DefaultBusy),
    ("steer", ChatInputModeKind::ExplicitSteer),
    ("queue", ChatInputModeKind::ExplicitQueue),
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
        action: EffectiveChatModeAction::PassThroughRaw,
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
    let input_kind = lut::lookup_unique(CHAT_INPUT_MODE_TOKEN_TABLE, |(token, _)| {
        token.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .map(|(_, kind)| *kind)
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

// @table:decisions object=IntakeFailureMessageRule module=intake_op
const INTAKE_FAILURE_MESSAGE_TABLE: &[(IntakeFailure, &'static str)] = &[
    (IntakeFailure::Endpoint, "无法连接模型，请检查模型配置。"),
    (IntakeFailure::Upstream, "模型请求失败，请稍后重试。"),
    (IntakeFailure::InvalidDecision, "模型未返回有效的处理决定，请重试。"),
    (IntakeFailure::Forbidden, "当前对话无法处理该目标或操作。"),
    (IntakeFailure::InvalidAgent, "角色入口红线：请向全局协调员或项目显式助手发送消息。"),
    (IntakeFailure::InvalidMode, "不支持该消息发送方式。"),
];

pub fn intake_failure_message(reason: IntakeFailure) -> &'static str {
    lut::lookup_value(INTAKE_FAILURE_MESSAGE_TABLE, &reason)
        .expect("INTAKE_FAILURE_MESSAGE_TABLE reasons must be unique")
        .expect("INTAKE_FAILURE_MESSAGE_TABLE covers every intake failure")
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
    #[serde(default)]
    pub actions: Vec<ExplicitIntakeDecision>,
    #[serde(default)]
    pub extra_keys: std::collections::BTreeMap<String, serde_json::Value>,
}

impl IntakeParseResult {
    pub fn single(decision: ExplicitIntakeDecision, session_title: Option<String>) -> Self {
        Self {
            decision,
            session_title,
            actions: Vec::new(),
            extra_keys: std::collections::BTreeMap::new(),
        }
    }

    pub fn resolved_decisions(&self) -> Vec<ExplicitIntakeDecision> {
        pipeline_runtime::operators::mux::mux2_lazy(
            self.actions.is_empty(),
            (),
            |_| vec![self.decision.clone()],
            |_| self.actions.clone(),
        )
    }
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

// @table:protocols id=ha_operators.placeholder_auto_project_name_wire object=PlaceholderAutoProjectName direction=inbound protocol=placeholder-auto-project-name-wire module=intake
const PLACEHOLDER_AUTO_PROJECT_NAME_TABLE: &[(&str, bool)] = &[
    ("新项目", true),
    ("已完成", true),
];

fn is_placeholder_auto_project_name(name: &str) -> bool {
    appsdk_table_engine::find_rule(PLACEHOLDER_AUTO_PROJECT_NAME_TABLE, |row| row.0 == name)
        .expect("PLACEHOLDER_AUTO_PROJECT_NAME_TABLE must have unique names")
        .is_some_and(|row| row.1)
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
        if cleaned.is_empty() || is_placeholder_auto_project_name(&cleaned) {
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

// @table:decisions object=IntakeDecisionKnownKey module=intake_op
const KNOWN_SINGLE_DECISION_KEYS_TABLE: &[(&'static str, ())] = &[
    ("kind", ()),
    ("answer", ()),
    ("projectId", ()),
    ("directive", ()),
    ("reason", ()),
    ("taskId", ()),
    ("action", ()),
    ("title", ()),
    ("targetAgentKey", ()),
    ("ask.user", ()),
];

fn validate_decision(decision: &ExplicitIntakeDecision) -> bool {
    use ExplicitIntakeDecision::*;
    match decision {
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
        } => {
            valid_field(project_id)
                && valid_field(directive)
                && reason.as_deref().is_none_or(valid_field)
        }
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
    }
}

/// Consume either a single decision JSON object or a multi-action JSON object (`"actions": [...]`)
/// with optional `sessionTitle` (alias `projectTitle`) and extra structured top-level keys.
/// A single Markdown fence is allowed by the replay contract.
pub fn parse_intake_result(raw: &str, _original: &str) -> IntakeParseResult {
    let raw = raw.trim();
    let candidate = extract_single_fenced_block(raw).unwrap_or(raw).trim();
    let rejected = IntakeParseResult::single(
        ExplicitIntakeDecision::Rejected(IntakeFailure::InvalidDecision),
        None,
    );
    let Ok(serde_json::Value::Object(mut obj)) =
        serde_json::from_str::<serde_json::Value>(candidate)
    else {
        return rejected;
    };
    let raw_session_title = obj
        .remove("sessionTitle")
        .filter(|v| !v.is_null())
        .or_else(|| obj.remove("projectTitle"));
    obj.remove("projectTitle");
    let session_title = match raw_session_title {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            if !valid_field(&s) {
                return rejected;
            }
            Some(s)
        }
        Some(_) => return rejected,
    };

    if let Some(actions_val) = obj.remove("actions") {
        let serde_json::Value::Array(items) = actions_val else {
            return rejected;
        };
        if items.is_empty() {
            return rejected;
        }
        let mut actions = Vec::with_capacity(items.len());
        for item in items {
            let Ok(decision) = serde_json::from_value::<ExplicitIntakeDecision>(item) else {
                return rejected;
            };
            if !validate_decision(&decision) {
                return rejected;
            }
            actions.push(decision);
        }
        let first = actions[0].clone();
        let extra_keys: std::collections::BTreeMap<String, serde_json::Value> =
            obj.into_iter().collect();
        return IntakeParseResult {
            decision: first,
            session_title,
            actions,
            extra_keys,
        };
    }

    let mut decision_map = serde_json::Map::new();
    let mut extra_keys = std::collections::BTreeMap::new();
    for (key, value) in obj {
        if lut::contains_key(KNOWN_SINGLE_DECISION_KEYS_TABLE, &key.as_str())
            .expect("KNOWN_SINGLE_DECISION_KEYS_TABLE keys must be unique")
        {
            decision_map.insert(key, value);
        } else {
            extra_keys.insert(key, value);
        }
    }
    let Ok(decision) = serde_json::from_value::<ExplicitIntakeDecision>(
        serde_json::Value::Object(decision_map),
    ) else {
        return rejected;
    };
    if !validate_decision(&decision) {
        return rejected;
    }
    IntakeParseResult {
        decision,
        session_title,
        actions: Vec::new(),
        extra_keys,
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
            .is_none_or(|items| items.len() <= 6)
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

ha_types::impl_rule_match! {
    UserFifoAckRule as UserFifoAckFacts { opt: [phase, has_task_journal_receipt, target_task_has_pending_approval, has_chat_receipt, chat_receipt_bound_to_task, queued_targets_specific_task]; }
}

/// Evaluates `USER_FIFO_ACK_TABLE` via `appsdk_table_engine::find_rule` (`Mode::Unique`).
pub fn evaluate_user_fifo_ack(facts: UserFifoAckFacts) -> Result<UserFifoAckAction, String> {
    ha_types::table_match::unique(USER_FIFO_ACK_TABLE, &facts, "USER_FIFO_ACK_TABLE", |r| r.action)
}

pub fn can_steer(agent: &CanonicalAgentKey, task: &TaskSnapshot) -> bool {
    task.agent_key.as_deref() == Some(agent.canonical.as_str())
        && task.subagent_role.is_none()
        && task.parent_task_id.is_none()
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
                    has_enabled_mcp_servers: false,
                })
                .allow_ask_user
        }
    };
    allowed.then_some(()).ok_or(IntakeFailure::Forbidden)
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
        description: "清空当前会话上下文与输入区状态",
    },
    SessionSlashCommandRule {
        literal: "/new",
        command: "new",
        kind: SessionSlashCommandKind::New,
        chat_kind: ChatSlashCommandKind::New,
        description: "新建主会话（旧主会话归档为历史）",
    },
    SessionSlashCommandRule {
        literal: "/side",
        command: "side",
        kind: SessionSlashCommandKind::Side,
        chat_kind: ChatSlashCommandKind::Side,
        description: "开启旁路子会话（主会话保留不变）",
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn effective_chat_mode_passes_through_default_busy_steer() {
        for raw in [None, Some(""), Some("auto"), Some("classify"), Some("flush")] {
            assert_eq!(
                resolve_effective_chat_mode(raw, false, false, ha_types::BusyInputMode::Steer),
                raw.map(ToString::to_string),
                "default mode {raw:?} with BusyInputMode::Steer must pass through instead of forcing steer"
            );
        }
        assert_eq!(
            resolve_effective_chat_mode(Some("steer"), false, false, ha_types::BusyInputMode::Steer),
            Some("steer".to_string())
        );
        assert_eq!(
            resolve_effective_chat_mode(Some("queue"), false, false, ha_types::BusyInputMode::Steer),
            Some("queue".to_string())
        );
        assert_eq!(
            resolve_effective_chat_mode(Some("auto"), false, false, ha_types::BusyInputMode::Queue),
            Some("queue".to_string())
        );
    }

    #[test]
    fn parse_intake_result_supports_single_decision_with_extra_keys() {
        let raw = r#"{"kind":"dispatch","title":"修复列表分页","directive":"修复前端分页偏移","sessionTitle":"分页修复","priority":"high","tags":["ui","p1"]}"#;
        let parsed = parse_intake_result(raw, raw);
        assert_eq!(
            parsed.decision,
            ExplicitIntakeDecision::Dispatch {
                title: "修复列表分页".to_string(),
                directive: "修复前端分页偏移".to_string(),
                target_agent_key: None,
            }
        );
        assert_eq!(parsed.session_title.as_deref(), Some("分页修复"));
        assert!(parsed.actions.is_empty());
        assert_eq!(parsed.extra_keys.get("priority"), Some(&json!("high")));
        assert_eq!(parsed.extra_keys.get("tags"), Some(&json!(["ui", "p1"])));
        assert_eq!(parsed.resolved_decisions().len(), 1);
    }

    #[test]
    fn parse_intake_result_supports_multi_action_with_extra_keys() {
        let raw = r#"```json
{
  "sessionTitle": "并行需求处理",
  "priority": "urgent",
  "actions": [
    {"kind": "route_task", "taskId": "task-1", "action": "amend", "directive": "补充边界条件"},
    {"kind": "dispatch", "title": "新建文档任务", "directive": "更新接口文档"}
  ]
}
```"#;
        let parsed = parse_intake_result(raw, raw);
        assert_eq!(parsed.session_title.as_deref(), Some("并行需求处理"));
        assert_eq!(parsed.actions.len(), 2);
        assert_eq!(parsed.decision, parsed.actions[0]);
        assert_eq!(parsed.resolved_decisions(), parsed.actions);
        assert_eq!(parsed.extra_keys.get("priority"), Some(&json!("urgent")));
        assert!(!parsed.extra_keys.contains_key("actions"));
        assert!(!parsed.extra_keys.contains_key("sessionTitle"));
    }

    #[test]
    fn parse_intake_result_rejects_empty_or_invalid_actions() {
        let cases = [
            r#"{"sessionTitle":"空动作","actions":[]}"#,
            r#"{"sessionTitle":"非数组","actions":{"kind":"answer","answer":"hi"}}"#,
            r#"{"sessionTitle":"含非法动作","actions":[{"kind":"answer","answer":"ok"},{"kind":"route_task","taskId":"t1","action":"bogus","directive":"x"}]}"#,
            r#"{"sessionTitle":"动作含未知字段","actions":[{"kind":"answer","answer":"ok","extra":1}]}"#,
            r#"{"sessionTitle":"动作含工具标记","actions":[{"kind":"answer","answer":"<tool_call>bad"}]}"#,
            r#"{"sessionTitle":"<tool_call>bad","actions":[{"kind":"answer","answer":"ok"}]}"#,
        ];
        for raw in cases {
            let parsed = parse_intake_result(raw, raw);
            assert_eq!(
                parsed.decision,
                ExplicitIntakeDecision::Rejected(IntakeFailure::InvalidDecision),
                "expected rejection for {raw}"
            );
            assert!(parsed.actions.is_empty());
        }
    }
}
