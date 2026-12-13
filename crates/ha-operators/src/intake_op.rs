use crate::fsm::{self, ApprovalRouteTarget, ApprovalTrigger, TaskOp, TaskOpContext};
use ha_types::{CanonicalAgentKey, ConsoleAgentRole, KernelError, TaskSnapshot};
use serde::{Deserialize, Serialize};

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

impl From<IntakeFailure> for KernelError {
    fn from(reason: IntakeFailure) -> Self {
        use IntakeFailure::*;
        let message = match reason {
            Endpoint => "无法连接模型，请检查模型配置。",
            Upstream => "模型请求失败，请稍后重试。",
            InvalidDecision => "模型未返回有效的处理决定，请重试。",
            Forbidden => "当前对话无法处理该目标或操作。",
            InvalidAgent => "角色入口红线：请向全局协调员或项目显式助手发送消息。",
            InvalidMode => "不支持该消息发送方式。",
        };
        Self::Invalid(message.into())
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
            ha_config::OPERATION_CONTRACT_TABLE
                .iter()
                .any(|op| prefix.ends_with(op.name) || op.aliases.iter().any(|alias| prefix.ends_with(alias)))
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
            .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>' | '`' | ' '))
            .trim_end_matches(|c: char| matches!(c, '`' | ' ' | '。' | '.' | '!' | '！' | '?' | '？'))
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

/// Consume exactly one decision. A complete Markdown fence is allowed by the replay contract.
pub fn parse_intake_result(raw: &str, _original: &str) -> IntakeParseResult {
    let raw = raw.trim();
    let candidate = raw
        .strip_prefix("```json")
        .or_else(|| raw.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(raw)
        .trim();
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
        } => valid_field(task_id) && action.eq_ignore_ascii_case("steer") && valid_field(directive),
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

pub fn parse_intake_decision(raw: &str, original: &str) -> ExplicitIntakeDecision {
    parse_intake_result(raw, original).decision
}

pub fn chat_agent(key: &str) -> Result<CanonicalAgentKey, IntakeFailure> {
    let agent = ha_types::parse_canonical_agent_key(key).map_err(|_| IntakeFailure::InvalidAgent)?;
    // The read-only auditor also has a chat surface, separate from external task creation.
    let entry = (fsm::is_external_inbound_role_allowed(agent.role)
        || agent.role == ConsoleAgentRole::Auditor)
        && (agent.role != ConsoleAgentRole::Ceo || agent.is_global);
    entry.then_some(agent).ok_or(IntakeFailure::InvalidAgent)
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
        op: ChatRoute::Steer,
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
        let dec = parse_intake_decision(raw, "fallback");
        assert_eq!(
            dec,
            ExplicitIntakeDecision::RouteTask {
                task_id: "task-123".into(),
                action: "steer".into(),
                directive: "审计算子化进度".into(),
            }
        );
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
            parse_intake_decision(r#"{"kind":"answer","answer":"ok"}"#, ""),
            ExplicitIntakeDecision::Answer { answer: "ok".into() }
        );
        let relay = r#"{"question":"q","approvalItem":"a","background":"b","doneSoFar":"c","blocker":"d","whyHumanRequired":"e","whyAgentCannotDo":"f","options":["x","y"]}"#;
        let request = parse_intake_decision(&format!(r#"{{"kind":"relay","ask.user":{relay}}}"#), "");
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
}
