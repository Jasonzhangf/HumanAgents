//! Strongly typed wire DTOs for tolerant live-sync hydration payloads.
//!
//! Hydration accepts both camelCase and legacy snake_case keys plus partial
//! payloads; these DTOs centralize alias/default normalization so chip-pure
//! hydration modules only map typed values into UI store models.

use crate::store::{AgentSessionEntry, ChatSessionSummary, ProviderPoolOption};
use ha_types::{ApprovalKind, AskOption, PendingApproval, PendingAsk, PlanStep, PlanStepStatus};
use serde::Deserialize;
use serde_json::Value;

fn clean_opt(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn clean_or(value: Option<String>, fallback: &str) -> String {
    clean_opt(value).unwrap_or_else(|| fallback.to_string())
}

fn clean_default(value: Option<String>) -> String {
    clean_opt(value).unwrap_or_default()
}

/* ---------------- Plan steps ---------------- */

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PlanStepWire {
    id: Option<String>,
    #[serde(alias = "step")]
    title: Option<String>,
    #[serde(alias = "state")]
    status: Option<String>,
    #[serde(alias = "previous_title")]
    previous_title: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PlanStepsEnvelope {
    #[serde(alias = "plan_steps")]
    plan_steps: Option<Vec<PlanStepWire>>,
}

fn parse_plan_step_status(raw: &str) -> PlanStepStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pending" => PlanStepStatus::Pending,
        "in_progress" | "inprogress" => PlanStepStatus::InProgress,
        "done" | "completed" => PlanStepStatus::Done,
        "edited" => PlanStepStatus::Edited,
        "removed" => PlanStepStatus::Removed,
        "failed" => PlanStepStatus::Failed,
        "skipped" => PlanStepStatus::Skipped,
        _ => PlanStepStatus::Pending,
    }
}

pub(crate) fn parse_plan_steps_value(v: &Value) -> Vec<PlanStep> {
    let Ok(envelope) = serde_json::from_value::<PlanStepsEnvelope>(v.clone()) else {
        return Vec::new();
    };
    envelope
        .plan_steps
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(idx, step)| {
            let title = clean_opt(step.title)?;
            let id = clean_opt(step.id).unwrap_or_else(|| format!("step-{}", idx + 1));
            Some(PlanStep {
                id,
                title,
                status: parse_plan_step_status(step.status.as_deref().unwrap_or("pending")),
                previous_title: clean_opt(step.previous_title),
            })
        })
        .collect()
}

/* ---------------- Pending ask / approval ---------------- */

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AskOptionWire {
    Label(String),
    Object {
        label: Option<String>,
        value: Option<String>,
    },
    Other(Value),
}

impl AskOptionWire {
    fn into_label(self) -> Option<String> {
        match self {
            Self::Label(label) => clean_opt(Some(label)),
            Self::Object { label, value } => clean_opt(label).or_else(|| clean_opt(value)),
            Self::Other(_) => None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingAskWire {
    question: Option<String>,
    title: Option<String>,
    #[serde(alias = "asked_by")]
    asked_by: Option<String>,
    #[serde(alias = "multi_select")]
    multi_select: bool,
    options: Vec<AskOptionWire>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingAskEnvelope {
    #[serde(alias = "pending_ask")]
    pending_ask: Option<PendingAskWire>,
}

pub(crate) fn parse_pending_ask_value(v: &Value) -> Option<PendingAsk> {
    let envelope = serde_json::from_value::<PendingAskEnvelope>(v.clone()).ok()?;
    let ask = envelope.pending_ask?;
    let question = clean_opt(ask.question).or_else(|| clean_opt(ask.title))?;
    let options = ask
        .options
        .into_iter()
        .filter_map(AskOptionWire::into_label)
        .map(|label| AskOption { label })
        .collect();
    Some(PendingAsk {
        question,
        options,
        asked_by: clean_opt(ask.asked_by),
        multi_select: ask.multi_select,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingApprovalWire {
    #[serde(alias = "approval_id")]
    approval_id: Option<String>,
    kind: Option<String>,
    #[serde(alias = "approval_kind")]
    approval_kind: Option<String>,
    reason: Option<String>,
    title: Option<String>,
    #[serde(alias = "requested_by")]
    requested_by: Option<String>,
    #[serde(alias = "origin_initiator")]
    origin_initiator: Option<String>,
    #[serde(alias = "current_approver")]
    current_approver: Option<String>,
    #[serde(alias = "escalation_chain")]
    escalation_chain: Vec<String>,
    #[serde(alias = "requires_human")]
    requires_human: Option<bool>,
    #[serde(alias = "created_at")]
    created_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingApprovalEnvelope {
    #[serde(alias = "pending_approval")]
    pending_approval: Option<PendingApprovalWire>,
}

pub(crate) fn parse_pending_approval_value(v: &Value) -> Option<PendingApproval> {
    let envelope = serde_json::from_value::<PendingApprovalEnvelope>(v.clone()).ok()?;
    let approval = envelope.pending_approval?;
    let kind_raw = approval
        .kind
        .or(approval.approval_kind)
        .unwrap_or_else(|| "permission".to_string())
        .trim()
        .to_ascii_lowercase();
    let kind = if kind_raw == "feedback" {
        ApprovalKind::Feedback
    } else {
        ApprovalKind::Permission
    };
    let requested_by = clean_default(approval.requested_by);
    let origin_initiator = clean_opt(approval.origin_initiator)
        .unwrap_or_else(|| requested_by.clone());
    let current_approver = clean_default(approval.current_approver);
    let requires_human = approval
        .requires_human
        .unwrap_or_else(|| current_approver == "human");
    let escalation_chain = approval
        .escalation_chain
        .into_iter()
        .filter_map(|item| clean_opt(Some(item)))
        .collect();
    Some(PendingApproval {
        approval_id: clean_or(approval.approval_id, "ap"),
        kind,
        reason: clean_default(approval.reason.or(approval.title)),
        requested_by,
        origin_initiator,
        current_approver,
        escalation_chain,
        requires_human,
        blocked_capability: None,
        created_at: clean_default(approval.created_at),
    })
}

/* ---------------- Chat session summaries ---------------- */

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChatSessionSummaryWire {
    #[serde(alias = "session_id")]
    session_id: Option<String>,
    #[serde(alias = "sessionTitle")]
    title: Option<String>,
    #[serde(alias = "is_main")]
    is_main: Option<bool>,
    #[serde(alias = "is_sub_session")]
    is_sub_session: Option<bool>,
    #[serde(alias = "has_live_task")]
    has_live_task: Option<bool>,
    #[serde(alias = "accepts_external_ingress")]
    accepts_external_ingress: Option<bool>,
    #[serde(alias = "last_message_preview")]
    last_message_preview: Option<String>,
    #[serde(alias = "updated_at")]
    updated_at: Option<String>,
    archived: Option<bool>,
}

impl ChatSessionSummaryWire {
    fn into_summary(self) -> Option<ChatSessionSummary> {
        let session_id = clean_opt(self.session_id)?;
        let archived = self.archived.unwrap_or(false);
        let is_main = self.is_main.unwrap_or(session_id == "main");
        Some(ChatSessionSummary {
            title: clean_or(self.title, "会话"),
            accepts_external_ingress: self
                .accepts_external_ingress
                .unwrap_or(is_main && !archived),
            is_main,
            is_sub_session: self.is_sub_session.unwrap_or(false),
            has_live_task: self.has_live_task.unwrap_or(false),
            last_message_preview: clean_default(self.last_message_preview),
            updated_at: clean_default(self.updated_at),
            archived,
            session_id,
        })
    }
}

pub(crate) fn parse_session_summary_list(arr: &[Value]) -> Vec<ChatSessionSummary> {
    arr.iter()
        .filter_map(|s| {
            serde_json::from_value::<ChatSessionSummaryWire>(s.clone())
                .ok()
                .and_then(ChatSessionSummaryWire::into_summary)
        })
        .collect()
}

/* ---------------- Provider pool entries ---------------- */

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ProviderModelWire {
    Name(String),
    Object { id: Option<String> },
    Other(Value),
}

impl ProviderModelWire {
    fn into_name(self) -> Option<String> {
        match self {
            Self::Name(name) => clean_opt(Some(name)),
            Self::Object { id } => clean_opt(id),
            Self::Other(_) => None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ProviderPoolOptionWire {
    id: Option<String>,
    label: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    protocol: Option<String>,
    #[serde(alias = "base_url")]
    base_url: Option<String>,
    enabled: Option<bool>,
    #[serde(alias = "max_tokens")]
    max_tokens: Option<u64>,
    model: Option<String>,
    models: Option<Vec<ProviderModelWire>>,
    authorized: Option<bool>,
    effort: Option<String>,
}

pub(crate) fn parse_provider_pool_entry(p: &Value) -> Option<ProviderPoolOption> {
    let entry = serde_json::from_value::<ProviderPoolOptionWire>(p.clone()).ok()?;
    let id = clean_opt(entry.id)?;
    let label = clean_opt(entry.label)
        .or_else(|| clean_opt(entry.name))
        .unwrap_or_else(|| id.clone());
    let mut models = Vec::new();
    if let Some(model) = clean_opt(entry.model) {
        models.push(model);
    }
    for model in entry.models.unwrap_or_default() {
        if let Some(name) = model.into_name() {
            if !models.iter().any(|existing| existing == &name) {
                models.push(name);
            }
        }
    }
    let enabled = entry.enabled.unwrap_or(true);
    let authorized = entry.authorized.unwrap_or(enabled);
    let healthy = enabled && authorized;
    let kind = clean_or(entry.kind, "http");
    let max_tokens = entry.max_tokens.unwrap_or(32_768);
    let max_k = max_tokens / 1024;
    let quota_note = if !enabled {
        format!("{kind} · 已停用 · {max_k}K")
    } else if authorized {
        format!("{kind} · 在线可用 · max {max_k}K")
    } else {
        format!("{kind} · 待 OAuth 授权 · max {max_k}K")
    };
    Some(ProviderPoolOption {
        id,
        label,
        kind,
        protocol: clean_or(entry.protocol, "responses"),
        base_url: clean_default(entry.base_url),
        enabled,
        max_tokens,
        models,
        effort: clean_default(entry.effort),
        healthy,
        quota_note,
    })
}

/* ---------------- Project agents ---------------- */

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AgentEntryWire {
    key: Option<String>,
    role: Option<String>,
    name: Option<String>,
}

pub(crate) fn parse_agent_entries(
    proj_id: &str,
    agents_val: Option<&Value>,
) -> Vec<AgentSessionEntry> {
    let Some(arr) = agents_val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let wire = serde_json::from_value::<AgentEntryWire>(entry.clone()).ok()?;
            let key = clean_opt(wire.key)?;
            let name = clean_opt(wire.name).unwrap_or_else(|| key.clone());
            Some(AgentSessionEntry {
                key,
                role: clean_or(wire.role, "explicit"),
                name,
                project_id: proj_id.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_tolerant_plan_steps_and_pending_cards() {
        let steps = parse_plan_steps_value(&json!({
            "plan_steps": [
                { "step": "step one", "state": "inprogress" },
                { "id": "fixed", "title": "step two", "status": "completed", "previousTitle": "old" }
            ]
        }));
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].id, "step-1");
        assert_eq!(steps[0].status, PlanStepStatus::InProgress);
        assert_eq!(steps[1].status, PlanStepStatus::Done);
        assert_eq!(steps[1].previous_title.as_deref(), Some("old"));

        let ask = parse_pending_ask_value(&json!({
            "pending_ask": { "title": "Continue?", "multi_select": true, "options": ["yes", { "value": "no" }, 3] }
        }))
        .expect("pending ask");
        assert_eq!(ask.question, "Continue?");
        assert!(ask.multi_select);
        assert_eq!(ask.options.len(), 2);

        let approval = parse_pending_approval_value(&json!({
            "pendingApproval": { "approval_id": "ap-1", "approvalKind": "feedback", "title": "Review", "currentApprover": "human" }
        }))
        .expect("pending approval");
        assert_eq!(approval.kind, ApprovalKind::Feedback);
        assert_eq!(approval.reason, "Review");
        assert!(approval.requires_human);
    }

    #[test]
    fn parses_sessions_providers_and_agents_with_camel_and_snake_keys() {
        let sessions = parse_session_summary_list(&[json!({
            "session_id": "main", "sessionTitle": "  Main  ", "updated_at": " 2026-12-29T00:00:00Z "
        })]);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Main");
        assert!(sessions[0].is_main);
        assert!(sessions[0].accepts_external_ingress);

        let provider = parse_provider_pool_entry(&json!({
            "id": "rcc", "name": "RCC", "models": ["gpt-5.4", { "id": "gpt-5.5" }], "max_tokens": 65536
        }))
        .expect("provider");
        assert_eq!(provider.label, "RCC");
        assert_eq!(provider.protocol, "responses");
        assert_eq!(provider.models, vec!["gpt-5.4".to_string(), "gpt-5.5".to_string()]);
        assert_eq!(provider.quota_note, "http · 在线可用 · max 64K");

        let agents = parse_agent_entries(
            "proj-1",
            Some(&json!([{ "key": "proj-1:explicit", "name": " " }, { "key": "proj-1:ceo", "role": "ceo" }])),
        );
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0].name, "proj-1:explicit");
        assert_eq!(agents[0].role, "explicit");
        assert_eq!(agents[1].role, "ceo");
    }
}
