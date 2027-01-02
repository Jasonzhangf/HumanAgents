//! Strongly typed wire DTOs for tolerant live-sync hydration payloads.
//!
//! Hydration accepts both camelCase and legacy snake_case keys plus partial
//! payloads; these DTOs centralize alias/default normalization so chip-pure
//! hydration modules only map typed values into UI store models.

use crate::store::{
    AgentSessionEntry, ChatSessionSummary, ProjectProviderOverrideState, ProviderPoolOption,
    RoleRoutingSlot, TaskLiveTelemetry, UiV2AppStore, WorkspaceEntryRow, WorkspaceProjectEntry,
};
use std::collections::BTreeMap;
use ha_types::{
    ApprovalKind, AskOption, PendingApproval, PendingAsk, PlanStep, PlanStepStatus, ReviewReceipt,
    TaskErrorInfo, TaskSnapshot, TaskStatus,
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn wire_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_str().map(str::to_string))
}

fn wire_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_bool())
}

fn wire_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(super::value_as_u64_rounded(&value))
}

fn wire_vec_value<'de, D>(deserializer: D) -> Result<Option<Vec<Value>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_array().cloned())
}

fn wire_ask<'de, D>(deserializer: D) -> Result<Option<PendingAskWire>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn wire_approval<'de, D>(deserializer: D) -> Result<Option<PendingApprovalWire>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn wire_review_receipts<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<ReviewReceiptWire>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn wire_error<'de, D>(deserializer: D) -> Result<Option<TaskErrorWire>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn wire_stats<'de, D>(deserializer: D) -> Result<Option<LiveStatsWire>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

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
                status: step
                    .status
                    .as_deref()
                    .and_then(PlanStepStatus::parse_loose)?,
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
    Other(serde::de::IgnoredAny),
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

#[cfg(test)]
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingAskEnvelope {
    #[serde(alias = "pending_ask")]
    pending_ask: Option<PendingAskWire>,
}

impl PendingAskWire {
    fn into_pending_ask(self) -> Option<PendingAsk> {
        let question = clean_opt(self.question).or_else(|| clean_opt(self.title))?;
        let options = self
            .options
            .into_iter()
            .filter_map(AskOptionWire::into_label)
            .map(|label| AskOption { label })
            .collect();
        Some(PendingAsk {
            question,
            options,
            asked_by: clean_opt(self.asked_by),
            multi_select: self.multi_select,
        })
    }
}

#[cfg(test)]
pub(crate) fn parse_pending_ask_value(v: &Value) -> Option<PendingAsk> {
    let envelope = serde_json::from_value::<PendingAskEnvelope>(v.clone()).ok()?;
    envelope.pending_ask?.into_pending_ask()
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

#[cfg(test)]
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingApprovalEnvelope {
    #[serde(alias = "pending_approval")]
    pending_approval: Option<PendingApprovalWire>,
}

impl PendingApprovalWire {
    fn into_pending_approval(self) -> PendingApproval {
        let kind_raw = self
            .kind
            .or(self.approval_kind)
            .unwrap_or_else(|| "permission".to_string())
            .trim()
            .to_ascii_lowercase();
        let kind = if kind_raw == "feedback" {
            ApprovalKind::Feedback
        } else {
            ApprovalKind::Permission
        };
        let requested_by = clean_default(self.requested_by);
        let origin_initiator =
            clean_opt(self.origin_initiator).unwrap_or_else(|| requested_by.clone());
        let current_approver = clean_default(self.current_approver);
        let requires_human = self
            .requires_human
            .unwrap_or_else(|| current_approver == "human");
        let escalation_chain = self
            .escalation_chain
            .into_iter()
            .filter_map(|item| clean_opt(Some(item)))
            .collect();
        PendingApproval {
            approval_id: clean_or(self.approval_id, "ap"),
            kind,
            reason: clean_default(self.reason.or(self.title)),
            requested_by,
            origin_initiator,
            current_approver,
            escalation_chain,
            requires_human,
            blocked_capability: None,
            created_at: clean_default(self.created_at),
        }
    }
}

#[cfg(test)]
pub(crate) fn parse_pending_approval_value(v: &Value) -> Option<PendingApproval> {
    let envelope = serde_json::from_value::<PendingApprovalEnvelope>(v.clone()).ok()?;
    Some(envelope.pending_approval?.into_pending_approval())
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
                .filter(|sum| !sum.session_id.trim().starts_with("task-"))
        })
        .collect()
}

/* ---------------- Provider pool entries ---------------- */

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ProviderModelWire {
    Name(String),
    Object { id: Option<String> },
    Other(serde::de::IgnoredAny),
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
struct OAuthStatusWire {
    authorized: Option<bool>,
    email: Option<String>,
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
    #[serde(alias = "has_api_key")]
    has_api_key: Option<bool>,
    #[serde(alias = "first_response_timeout_ms")]
    first_response_timeout_ms: Option<u64>,
    #[serde(alias = "timeout_ms")]
    timeout_ms: Option<u64>,
    #[serde(alias = "max_in_flight")]
    max_in_flight: Option<usize>,
    headers: Option<BTreeMap<String, String>>,
    #[serde(alias = "send_prompt_cache_key")]
    send_prompt_cache_key: Option<bool>,
    #[serde(alias = "prompt_cache_retention")]
    prompt_cache_retention: Option<String>,
    #[serde(alias = "anthropic_cache_ttl")]
    anthropic_cache_ttl: Option<String>,
    #[serde(alias = "oauth_status")]
    oauth_status: Option<OAuthStatusWire>,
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
    for model in entry.models.unwrap_or_default() {
        if let Some(name) = model.into_name() {
            if !models.iter().any(|existing| existing == &name) {
                models.push(name);
            }
        }
    }
    let explicit_model = clean_opt(entry.model);
    if let Some(ref model) = explicit_model {
        if !models.iter().any(|existing| existing == model) {
            models.push(model.clone());
        }
    }
    let default_model = explicit_model
        .or_else(|| models.first().cloned())
        .unwrap_or_default();
    let enabled = entry.enabled.unwrap_or(true);
    let oauth_auth = entry.oauth_status.as_ref().and_then(|s| s.authorized);
    let oauth_email = entry
        .oauth_status
        .as_ref()
        .and_then(|s| clean_opt(s.email.clone()))
        .unwrap_or_default();
    let kind = clean_or(entry.kind, "http");
    let authorized = if kind == "codex-oauth" {
        oauth_auth.or(entry.authorized).unwrap_or(false)
    } else {
        entry.authorized.or(oauth_auth).unwrap_or(enabled)
    };
    let healthy = enabled && authorized;
    let max_tokens = entry.max_tokens.unwrap_or(32_768);
    let first_response_timeout_ms = entry.first_response_timeout_ms.unwrap_or(90_000);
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
        default_model,
        models,
        has_api_key: entry.has_api_key.unwrap_or(false),
        first_response_timeout_ms,
        timeout_ms: entry.timeout_ms,
        max_in_flight: entry.max_in_flight,
        headers: entry.headers.unwrap_or_default(),
        send_prompt_cache_key: entry.send_prompt_cache_key,
        prompt_cache_retention: clean_default(entry.prompt_cache_retention),
        anthropic_cache_ttl: clean_default(entry.anthropic_cache_ttl),
        oauth_authorized: oauth_auth.unwrap_or(authorized),
        oauth_email,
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

/* ---------------- Task snapshot & live telemetry ---------------- */

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ReviewReceiptWire {
    #[serde(alias = "receipt_id", deserialize_with = "wire_string")]
    receipt_id: Option<String>,
    #[serde(alias = "review_ticket_id", deserialize_with = "wire_string")]
    review_ticket_id: Option<String>,
    #[serde(alias = "reviewer_task_id", deserialize_with = "wire_string")]
    reviewer_task_id: Option<String>,
    #[serde(alias = "reviewed_task_id", deserialize_with = "wire_string")]
    reviewed_task_id: Option<String>,
    #[serde(alias = "reviewer_agent_key", deserialize_with = "wire_string")]
    reviewer_agent_key: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    verdict: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    summary: Option<String>,
    #[serde(alias = "issued_at", deserialize_with = "wire_string")]
    issued_at: Option<String>,
}

impl ReviewReceiptWire {
    fn into_receipt(self, task_id: &str) -> ReviewReceipt {
        ReviewReceipt {
            receipt_id: clean_or(self.receipt_id, "rcpt"),
            review_ticket_id: clean_opt(self.review_ticket_id),
            reviewer_task_id: clean_or(self.reviewer_task_id, task_id),
            reviewed_task_id: clean_opt(self.reviewed_task_id),
            reviewed_delivery_version: None,
            reviewer_agent_key: clean_or(self.reviewer_agent_key, "reviewer"),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: clean_or(self.verdict, "pass"),
            summary: clean_default(self.summary),
            report_path: None,
            issued_at: clean_default(self.issued_at),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TaskErrorWire {
    #[serde(deserialize_with = "wire_string")]
    message: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    code: Option<String>,
    #[serde(deserialize_with = "wire_bool")]
    retryable: Option<bool>,
    #[serde(alias = "recovery_class", deserialize_with = "wire_string")]
    recovery_class: Option<String>,
}

impl TaskErrorWire {
    fn into_error(self) -> Option<TaskErrorInfo> {
        let message = clean_opt(self.message).or_else(|| clean_opt(self.code.clone()))?;
        Some(TaskErrorInfo {
            code: clean_or(self.code, "ERR"),
            message,
            retryable: self.retryable.unwrap_or(false),
            recovery_class: clean_opt(self.recovery_class)
                .and_then(|raw| ha_types::parse_error_recovery_class(&Value::String(raw))),
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TaskSnapshotWire {
    #[serde(alias = "task_id", deserialize_with = "wire_string")]
    task_id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    title: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    directive: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    status: Option<String>,
    #[serde(alias = "subagent_role", deserialize_with = "wire_string")]
    subagent_role: Option<String>,
    #[serde(alias = "interactive_mode", deserialize_with = "wire_string")]
    interactive_mode: Option<String>,
    #[serde(alias = "owner_epoch", deserialize_with = "wire_u64")]
    owner_epoch: Option<u64>,
    #[serde(alias = "turn_count", deserialize_with = "wire_u64")]
    turn_count: Option<u64>,
    #[serde(deserialize_with = "wire_bool")]
    archived: Option<bool>,
    #[serde(alias = "requires_manager_acceptance", deserialize_with = "wire_bool")]
    requires_manager_acceptance: Option<bool>,
    #[serde(alias = "waiting_question", deserialize_with = "wire_string")]
    waiting_question: Option<String>,
    #[serde(alias = "pending_ask", deserialize_with = "wire_ask")]
    pending_ask: Option<PendingAskWire>,
    #[serde(alias = "review_receipts", deserialize_with = "wire_review_receipts")]
    review_receipts: Option<Vec<ReviewReceiptWire>>,
    #[serde(alias = "project_id", deserialize_with = "wire_string")]
    project_id: Option<String>,
    #[serde(alias = "agent_key", deserialize_with = "wire_string")]
    agent_key: Option<String>,
    #[serde(alias = "parent_task_id", deserialize_with = "wire_string")]
    parent_task_id: Option<String>,
    #[serde(alias = "ticket_id", deserialize_with = "wire_string")]
    ticket_id: Option<String>,
    #[serde(alias = "creator_id", deserialize_with = "wire_string")]
    creator_id: Option<String>,
    #[serde(alias = "manager_id", deserialize_with = "wire_string")]
    manager_id: Option<String>,
    #[serde(alias = "leader_agent_key", deserialize_with = "wire_string")]
    leader_agent_key: Option<String>,
    #[serde(alias = "current_owner", deserialize_with = "wire_string")]
    current_owner: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    stage: Option<String>,
    #[serde(alias = "progress_note", deserialize_with = "wire_string")]
    progress_note: Option<String>,
    #[serde(alias = "closed_at", deserialize_with = "wire_string")]
    closed_at: Option<String>,
    #[serde(alias = "depends_on", deserialize_with = "wire_vec_value")]
    depends_on: Option<Vec<Value>>,
    #[serde(alias = "write_scope", alias = "writeScope", deserialize_with = "wire_vec_value")]
    write_scope: Option<Vec<Value>>,
    #[serde(alias = "session_id", deserialize_with = "wire_string")]
    session_id: Option<String>,
    #[serde(alias = "workspace_cwd", deserialize_with = "wire_string")]
    workspace_cwd: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    output: Option<String>,
    #[serde(alias = "created_at", deserialize_with = "wire_string")]
    created_at: Option<String>,
    #[serde(alias = "updated_at", deserialize_with = "wire_string")]
    updated_at: Option<String>,
    #[serde(alias = "lastError", alias = "last_error", deserialize_with = "wire_error")]
    error: Option<TaskErrorWire>,
    #[serde(alias = "pending_approval", deserialize_with = "wire_approval")]
    pending_approval: Option<PendingApprovalWire>,
    #[serde(alias = "plan_steps", deserialize_with = "lenient_plan_steps")]
    plan_steps: Option<Vec<PlanStepWire>>,
}

fn lenient_plan_steps<'de, D>(deserializer: D) -> Result<Option<Vec<PlanStepWire>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TaskOuterOverlayWire {
    #[serde(alias = "attributed_project_id", deserialize_with = "wire_string")]
    attributed_project_id: Option<String>,
    #[serde(alias = "project_id", deserialize_with = "wire_string")]
    project_id: Option<String>,
    #[serde(alias = "attributed_agent_key", deserialize_with = "wire_string")]
    attributed_agent_key: Option<String>,
    #[serde(alias = "agent_key", deserialize_with = "wire_string")]
    agent_key: Option<String>,
    #[serde(alias = "tree_effective_status", deserialize_with = "wire_string")]
    tree_effective_status: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    status: Option<String>,
}

fn depends_on_names(values: Option<Vec<Value>>) -> Vec<String> {
    values
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| clean_opt(value.as_str().map(str::to_string)))
        .collect()
}

pub(crate) fn project_task_snapshot_value(outer: &Value) -> Option<TaskSnapshot> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let wire = serde_json::from_value::<TaskSnapshotWire>(v.clone()).ok()?;
    let overlay = serde_json::from_value::<TaskOuterOverlayWire>(outer.clone()).unwrap_or_default();
    let task_id = clean_opt(wire.task_id)?;
    let title = clean_opt(wire.title)
        .or_else(|| clean_opt(wire.directive.clone()))
        .unwrap_or_else(|| task_id.clone());
    let directive = clean_opt(wire.directive).unwrap_or_else(|| title.clone());
    let status = [
        clean_opt(overlay.tree_effective_status),
        clean_opt(overlay.status),
        clean_opt(wire.status),
    ]
    .into_iter()
    .flatten()
    .find_map(|raw| TaskStatus::parse_loose(&raw))?;
    let pending_ask = wire.pending_ask.and_then(PendingAskWire::into_pending_ask);
    let waiting_question = clean_opt(wire.waiting_question)
        .or_else(|| pending_ask.as_ref().map(|ask| ask.question.clone()));
    let review_receipts = wire
        .review_receipts
        .unwrap_or_default()
        .into_iter()
        .map(|receipt| receipt.into_receipt(&task_id))
        .collect();
    let project_id = clean_opt(overlay.attributed_project_id)
        .or_else(|| clean_opt(overlay.project_id))
        .or_else(|| clean_opt(wire.project_id));
    let agent_key = clean_opt(wire.agent_key)
        .or_else(|| clean_opt(overlay.agent_key))
        .or_else(|| clean_opt(overlay.attributed_agent_key));
    let plan_steps = wire
        .plan_steps
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(idx, step)| {
            let title = clean_opt(step.title)?;
            Some(PlanStep {
                id: clean_opt(step.id).unwrap_or_else(|| format!("step-{}", idx + 1)),
                title,
                status: step
                    .status
                    .as_deref()
                    .and_then(PlanStepStatus::parse_loose)?,
                previous_title: clean_opt(step.previous_title),
            })
        })
        .collect();
    Some(TaskSnapshot {
        task_id,
        title,
        directive,
        goal_patches: Vec::new(),
        active_goal_patch_seq: 0,
        project_id,
        parent_task_id: clean_opt(wire.parent_task_id),
        origin_task_id: None,
        ticket_id: clean_opt(wire.ticket_id),
        bug_ids: Vec::new(),
        canonical_dispatch_kind: None,
        delivery_outcome: None,
        delivery_version: 1,
        requires_manager_acceptance: wire.requires_manager_acceptance.unwrap_or(false),
        accounted_delivery_sources: Vec::new(),
        consumed_delivery_ids: Vec::new(),
        creator_id: clean_opt(wire.creator_id),
        manager_id: clean_opt(wire.manager_id),
        leader_agent_key: clean_opt(wire.leader_agent_key),
        current_owner: clean_opt(wire.current_owner),
        proxy_agent: None,
        owner_epoch: wire.owner_epoch.unwrap_or(1),
        stage: clean_opt(wire.stage)
            .as_deref()
            .and_then(ha_types::TaskStage::parse_loose),
        resume_checkpoint_id: None,
        participants: Vec::new(),
        progress_note: clean_opt(wire.progress_note),
        closed_by: None,
        closed_at: clean_opt(wire.closed_at),
        requires_creator_close: false,
        subagent_role: clean_opt(wire.subagent_role)
            .as_deref()
            .and_then(ha_types::SubagentRole::parse_loose),
        interactive_mode: clean_opt(wire.interactive_mode)
            .as_deref()
            .and_then(ha_types::InteractiveMode::parse_loose),
        task_kind: None,
        task_category: ha_types::TaskCategory::Standard,
        dispatch_purpose: None,
        provider_id: None,
        model_override: None,
        provider_override_pinned: false,
        depends_on: depends_on_names(wire.depends_on),
        parent_wake_policy: None,
        dependency_requirements: Default::default(),
        accepted_delivery_event_id: None,
        accepted_delivery_version: None,
        manager_rejection_reason: None,
        write_scope: depends_on_names(wire.write_scope),
        enabled_mcp_servers: Vec::new(),
        images: Vec::new(),
        agent_key,
        session_id: clean_opt(wire.session_id),
        workspace_cwd: clean_opt(wire.workspace_cwd),
        status,
        output: clean_default(wire.output),
        turn_count: wire.turn_count.unwrap_or(0),
        retry_count: 0,
        created_at: clean_default(wire.created_at),
        updated_at: clean_default(wire.updated_at),
        checkpoint: None,
        checkpoints: Vec::new(),
        active_checkpoint_id: None,
        branch_epoch: 0,
        parent_branch_epoch: None,
        memory_scanned_at: None,
        memory_audit_source_task_ids: Vec::new(),
        error: wire.error.and_then(TaskErrorWire::into_error),
        waiting_question,
        executor_notice: None,
        pending_ask,
        pending_approval: wire
            .pending_approval
            .map(PendingApprovalWire::into_pending_approval),
        archived: wire.archived.unwrap_or(false),
        plan_steps,
        review_receipts,
        approved_extra_paths: Vec::new(),
        last_input_is_human_origin: false,
        last_board_seq: None,
        wake_on_board: None,
        changed_files: Vec::new(),
        latest_verification: None,
        prose_updates: Vec::new(),
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LiveStatsWire {
    #[serde(alias = "last_step_label", deserialize_with = "wire_string")]
    last_step_label: Option<String>,
    #[serde(alias = "first_call_at", deserialize_with = "wire_string")]
    first_call_at: Option<String>,
    #[serde(alias = "last_execution_at", deserialize_with = "wire_string")]
    last_execution_at: Option<String>,
    #[serde(alias = "last_activity_at", deserialize_with = "wire_string")]
    last_activity_at: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    model: Option<String>,
    #[serde(alias = "model_id", deserialize_with = "wire_string")]
    model_id: Option<String>,
    #[serde(alias = "provider_id", deserialize_with = "wire_string")]
    provider_id: Option<String>,
    #[serde(alias = "model_calls", deserialize_with = "wire_u64")]
    model_calls: Option<u64>,
    #[serde(alias = "tool_calls", deserialize_with = "wire_u64")]
    tool_calls: Option<u64>,
    #[serde(alias = "input_tokens", deserialize_with = "wire_u64")]
    input_tokens: Option<u64>,
    #[serde(alias = "output_tokens", deserialize_with = "wire_u64")]
    output_tokens: Option<u64>,
    #[serde(alias = "cached_input_tokens", deserialize_with = "wire_u64")]
    cached_input_tokens: Option<u64>,
    #[serde(alias = "total_tokens", deserialize_with = "wire_u64")]
    total_tokens: Option<u64>,
    #[serde(alias = "last_request_input_tokens", deserialize_with = "wire_u64")]
    last_request_input_tokens: Option<u64>,
    #[serde(alias = "last_request_output_tokens", deserialize_with = "wire_u64")]
    last_request_output_tokens: Option<u64>,
    #[serde(alias = "last_request_cached_input_tokens", deserialize_with = "wire_u64")]
    last_request_cached_input_tokens: Option<u64>,
    #[serde(alias = "last_request_latency_ms", deserialize_with = "wire_u64")]
    last_request_latency_ms: Option<u64>,
    #[serde(alias = "total_latency_ms", deserialize_with = "wire_u64")]
    total_latency_ms: Option<u64>,
    #[serde(alias = "context_window_tokens", alias = "contextWindowTokens", deserialize_with = "wire_u64")]
    context_window_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TelemetryWire {
    #[serde(alias = "task_id", deserialize_with = "wire_string")]
    task_id: Option<String>,
    #[serde(alias = "semantic_stage", deserialize_with = "wire_string")]
    semantic_stage: Option<String>,
    #[serde(alias = "wait_detail", deserialize_with = "wire_string")]
    wait_detail: Option<String>,
    #[serde(alias = "wait_fire_at", deserialize_with = "wire_string")]
    wait_fire_at: Option<String>,
    #[serde(alias = "progress_note", deserialize_with = "wire_string")]
    progress_note: Option<String>,
    #[serde(alias = "created_at", deserialize_with = "wire_string")]
    created_at: Option<String>,
    #[serde(alias = "updated_at", deserialize_with = "wire_string")]
    updated_at: Option<String>,
    #[serde(alias = "started_at", deserialize_with = "wire_string")]
    started_at: Option<String>,
    #[serde(alias = "last_execution_at", deserialize_with = "wire_string")]
    last_execution_at: Option<String>,
    #[serde(alias = "last_activity_at", deserialize_with = "wire_string")]
    last_activity_at: Option<String>,
    #[serde(alias = "model_override", deserialize_with = "wire_string")]
    model_override: Option<String>,
    #[serde(alias = "provider_id", deserialize_with = "wire_string")]
    provider_id: Option<String>,
    #[serde(alias = "turn_count", deserialize_with = "wire_u64")]
    turn_count: Option<u64>,
    #[serde(alias = "live_stats", deserialize_with = "wire_stats")]
    live_stats: Option<LiveStatsWire>,
}

pub(crate) fn extract_task_live_telemetry(outer: &Value) -> Option<(String, TaskLiveTelemetry)> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let snapshot = serde_json::from_value::<TelemetryWire>(v.clone()).ok()?;
    let outer_wire = serde_json::from_value::<TelemetryWire>(outer.clone()).unwrap_or_default();
    let task_id = clean_opt(snapshot.task_id)?;
    let stats = outer_wire
        .live_stats
        .clone()
        .or_else(|| snapshot.live_stats.clone())
        .unwrap_or_default();
    let semantic_stage =
        clean_default(clean_opt(outer_wire.semantic_stage).or_else(|| clean_opt(snapshot.semantic_stage)));
    let wait_detail =
        clean_default(clean_opt(outer_wire.wait_detail).or_else(|| clean_opt(snapshot.wait_detail)));
    let wait_fire_at =
        clean_default(clean_opt(outer_wire.wait_fire_at).or_else(|| clean_opt(snapshot.wait_fire_at)));
    let progress_note = clean_default(
        clean_opt(snapshot.progress_note).or_else(|| clean_opt(stats.last_step_label)),
    );
    let started_at = clean_default(
        clean_opt(snapshot.created_at)
            .or_else(|| clean_opt(outer_wire.started_at))
            .or_else(|| clean_opt(outer_wire.created_at))
            .or_else(|| clean_opt(stats.first_call_at)),
    );
    let last_activity_at = clean_default(
        clean_opt(outer_wire.last_execution_at)
            .or_else(|| clean_opt(outer_wire.last_activity_at))
            .or_else(|| clean_opt(snapshot.last_execution_at))
            .or_else(|| clean_opt(snapshot.last_activity_at))
            .or_else(|| clean_opt(stats.last_execution_at))
            .or_else(|| clean_opt(stats.last_activity_at))
            .or_else(|| clean_opt(snapshot.updated_at)),
    );
    let model = clean_default(
        clean_opt(stats.model)
            .or_else(|| clean_opt(stats.model_id))
            .or_else(|| clean_opt(snapshot.model_override)),
    );
    let provider_id = clean_default(
        clean_opt(stats.provider_id).or_else(|| clean_opt(snapshot.provider_id)),
    );
    let model_calls = stats.model_calls.unwrap_or(0);
    let tool_calls = stats.tool_calls.unwrap_or(0);
    let turn_count = snapshot.turn_count.unwrap_or(0);
    let input_tokens = stats.input_tokens.unwrap_or(0);
    let output_tokens = stats.output_tokens.unwrap_or(0);
    let cached_input_tokens = stats.cached_input_tokens.unwrap_or(0);
    let total_tokens = stats
        .total_tokens
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
    let step_count = tool_calls.saturating_add(model_calls).max(turn_count);
    Some((
        task_id,
        TaskLiveTelemetry {
            semantic_stage,
            wait_detail,
            wait_fire_at,
            progress_note,
            started_at,
            last_activity_at,
            model,
            provider_id,
            step_count,
            model_calls: model_calls.max(turn_count),
            tool_calls,
            input_tokens,
            output_tokens,
            cached_input_tokens,
            total_tokens,
            last_request_input_tokens: stats.last_request_input_tokens.unwrap_or(0),
            last_request_output_tokens: stats.last_request_output_tokens.unwrap_or(0),
            last_request_cached_input_tokens: stats.last_request_cached_input_tokens.unwrap_or(0),
            last_request_latency_ms: stats.last_request_latency_ms.unwrap_or(0),
            total_latency_ms: stats.total_latency_ms.unwrap_or(0),
            context_window_tokens: stats.context_window_tokens.unwrap_or(0),
        },
    ))
}

/* ---------------- Approvals inbox ---------------- */

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AuditAdviceWire {
    #[serde(deserialize_with = "wire_string")]
    status: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    state: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    verdict: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    decision: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    advice: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    summary: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    reason: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    message: Option<String>,
}

pub(crate) struct AuditAdviceHydration {
    pub(crate) status: String,
    pub(crate) verdict: String,
    pub(crate) advice: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ApprovalItemWire {
    #[serde(alias = "task_id", deserialize_with = "wire_string")]
    task_id: Option<String>,
    #[serde(alias = "ticket_key", deserialize_with = "wire_string")]
    ticket_key: Option<String>,
    #[serde(alias = "ticket_id", deserialize_with = "wire_string")]
    ticket_id: Option<String>,
    #[serde(alias = "project_id", deserialize_with = "wire_string")]
    project_id: Option<String>,
    #[serde(alias = "project_name", deserialize_with = "wire_string")]
    project_name: Option<String>,
    #[serde(alias = "issued_by", deserialize_with = "wire_string")]
    issued_by: Option<String>,
    #[serde(alias = "requested_by", deserialize_with = "wire_string")]
    requested_by: Option<String>,
    #[serde(alias = "agent_key", deserialize_with = "wire_string")]
    agent_key: Option<String>,
    #[serde(alias = "origin_initiator", deserialize_with = "wire_string")]
    origin_initiator: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    kind: Option<String>,
    #[serde(alias = "approval_kind", deserialize_with = "wire_string")]
    approval_kind: Option<String>,
    #[serde(alias = "kind_label", deserialize_with = "wire_string")]
    kind_label: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    reason: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    question: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    title: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    directive: Option<String>,
    #[serde(alias = "requested_by_label", deserialize_with = "wire_string")]
    requested_by_label: Option<String>,
    #[serde(deserialize_with = "wire_vec_value")]
    options: Option<Vec<Value>>,
    #[serde(alias = "multi_select", deserialize_with = "wire_bool")]
    multi_select: Option<bool>,
    #[serde(alias = "workspace_cwd", deserialize_with = "wire_string")]
    workspace_cwd: Option<String>,
    #[serde(alias = "audit_advice", deserialize_with = "wire_option_audit_advice")]
    audit_advice: Option<AuditAdviceWire>,
    #[serde(alias = "requires_human", deserialize_with = "wire_bool")]
    requires_human: Option<bool>,
    #[serde(alias = "current_approver", deserialize_with = "wire_string")]
    current_approver: Option<String>,
}

fn wire_option_audit_advice<'de, D>(
    deserializer: D,
) -> Result<Option<AuditAdviceWire>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<AuditAdviceWire>(value).ok())
}

pub(crate) struct ApprovalItemHydration {
    pub(crate) task_id: String,
    pub(crate) ticket_id: Option<String>,
    pub(crate) project_id: Option<String>,
    pub(crate) project_name: Option<String>,
    pub(crate) issued_by: Option<String>,
    pub(crate) origin_initiator: Option<String>,
    pub(crate) raw_kind: String,
    pub(crate) kind_label: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) requested_by_label: Option<String>,
    pub(crate) display_agent_key: Option<String>,
    pub(crate) options: Vec<String>,
    pub(crate) multi_select: bool,
    pub(crate) workspace_cwd: String,
    pub(crate) audit_advice: Option<AuditAdviceHydration>,
    pub(crate) has_human_override: bool,
}

fn parse_approval_options(options: Option<Vec<Value>>) -> Vec<String> {
    options
        .unwrap_or_default()
        .iter()
        .filter_map(|v| {
            let from_string = v.as_str().map(str::trim).filter(|s| !s.is_empty());
            if let Some(text) = from_string {
                return Some(text.to_string());
            }
            let obj = v.as_object()?;
            let label = obj.get("label").and_then(Value::as_str);
            let value = obj.get("value").and_then(Value::as_str);
            label
                .or(value)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect()
}

fn parse_approval_item(it: &Value) -> Option<ApprovalItemHydration> {
    let wire: ApprovalItemWire = serde_json::from_value(it.clone()).ok()?;
    let task_id = pick_trimmed(wire.task_id, None).unwrap_or_default();
    let ticket_id = pick_trimmed(wire.ticket_key, None).or(pick_trimmed(wire.ticket_id, None));
    let project_id = pick_trimmed(wire.project_id, None);
    let project_name = pick_trimmed(wire.project_name, None);
    let requested_by = pick_trimmed(wire.requested_by, None);
    let issued_by = pick_trimmed(wire.issued_by, requested_by.clone())
        .or_else(|| pick_trimmed(wire.agent_key.clone(), None));
    let origin_initiator = pick_trimmed(wire.origin_initiator, None);
    let raw_kind = pick_trimmed(wire.kind, None).or(pick_trimmed(wire.approval_kind, None)).unwrap_or_default();
    let kind_label = pick_trimmed(wire.kind_label, None);
    let title = pick_trimmed(wire.title, None).or(pick_trimmed(wire.directive, None));
    let reason = pick_trimmed(wire.reason, None).or(pick_trimmed(wire.question, None));
    let requested_by_label = pick_trimmed(wire.requested_by_label, None);
    let display_agent_key = pick_trimmed(wire.agent_key, requested_by);
    let options = parse_approval_options(wire.options);
    let multi_select = wire.multi_select.unwrap_or(false);
    let workspace_cwd = pick_trimmed(wire.workspace_cwd, None).unwrap_or_default();
    let audit_advice = wire.audit_advice.map(|adv| AuditAdviceHydration {
        status: pick_trimmed(adv.status, None).or(pick_trimmed(adv.state, None)).unwrap_or_else(|| "done".to_string()),
        verdict: pick_trimmed(adv.verdict, None).or(pick_trimmed(adv.decision, None)).unwrap_or_default(),
        advice: pick_trimmed(adv.advice, None)
            .or(pick_trimmed(adv.summary, None))
            .or_else(|| pick_trimmed(adv.reason, None).or(pick_trimmed(adv.message, None)))
            .unwrap_or_default(),
    });
    let current_approver = pick_trimmed(wire.current_approver, None);
    let has_human_override = wire.requires_human == Some(false)
        && current_approver.as_deref().is_some_and(|ca| ca != "human");
    Some(ApprovalItemHydration {
        task_id,
        ticket_id,
        project_id,
        project_name,
        issued_by,
        origin_initiator,
        raw_kind,
        kind_label,
        reason,
        title,
        requested_by_label,
        display_agent_key,
        options,
        multi_select,
        workspace_cwd,
        audit_advice,
        has_human_override,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ApprovalTicketWire {
    #[serde(alias = "ticket_key", deserialize_with = "wire_string")]
    ticket_key: Option<String>,
    #[serde(alias = "ticket_id", deserialize_with = "wire_string")]
    ticket_id: Option<String>,
    #[serde(alias = "project_id", deserialize_with = "wire_string")]
    project_id: Option<String>,
    #[serde(alias = "project_name", deserialize_with = "wire_string")]
    project_name: Option<String>,
    #[serde(alias = "issued_by", deserialize_with = "wire_string")]
    issued_by: Option<String>,
    #[serde(alias = "requested_by", deserialize_with = "wire_string")]
    requested_by: Option<String>,
    #[serde(alias = "origin_initiator", deserialize_with = "wire_string")]
    origin_initiator: Option<String>,
    #[serde(deserialize_with = "wire_vec_value")]
    items: Option<Vec<Value>>,
}

pub(crate) struct ApprovalTicketHydration {
    pub(crate) ticket_id: String,
    pub(crate) project_id: String,
    pub(crate) project_name: String,
    pub(crate) issued_by: String,
    pub(crate) origin_initiator: String,
    pub(crate) items: Vec<ApprovalItemHydration>,
}

pub(crate) struct ApprovalInboxHydration {
    pub(crate) tickets: Option<Vec<ApprovalTicketHydration>>,
    pub(crate) flat_items: Option<Vec<ApprovalItemHydration>>,
}

pub(crate) fn parse_approvals_inbox(val: &Value) -> ApprovalInboxHydration {
    #[derive(Debug, Default, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct InboxEnvelope {
        #[serde(deserialize_with = "wire_vec_value")]
        tickets: Option<Vec<Value>>,
        items: Option<Value>,
    }
    let envelope: InboxEnvelope = serde_json::from_value(val.clone()).unwrap_or_default();
    let tickets = envelope.tickets.map(|ticket_values| {
        ticket_values
            .iter()
            .filter_map(|tkt| serde_json::from_value::<ApprovalTicketWire>(tkt.clone()).ok())
            .map(|tkt| {
                let ticket_id = pick_trimmed(tkt.ticket_key, None)
                    .or(pick_trimmed(tkt.ticket_id, None))
                    .unwrap_or_else(|| "TKT".to_string());
                let project_id = pick_trimmed(tkt.project_id, None).unwrap_or_else(|| "global".to_string());
                let project_name = pick_trimmed(tkt.project_name, None)
                    .unwrap_or_else(|| project_id.clone());
                let issued_by = pick_trimmed(tkt.issued_by, None)
                    .or(pick_trimmed(tkt.requested_by, None))
                    .unwrap_or_default();
                let origin_initiator = pick_trimmed(tkt.origin_initiator, None).unwrap_or_default();
                let items = tkt
                    .items
                    .unwrap_or_default()
                    .iter()
                    .filter_map(parse_approval_item)
                    .collect();
                ApprovalTicketHydration {
                    ticket_id,
                    project_id,
                    project_name,
                    issued_by,
                    origin_initiator,
                    items,
                }
            })
            .collect()
    });
    let flat_values = envelope
        .items
        .as_ref()
        .and_then(Value::as_array)
        .or_else(|| val.as_array());
    let flat_items = flat_values.map(|arr| arr.iter().filter_map(parse_approval_item).collect());
    ApprovalInboxHydration {
        tickets,
        flat_items,
    }
}

/* ---------------- Runtime tasks / patrol / timers ---------------- */

fn pick_trimmed(a: Option<String>, b: Option<String>) -> Option<String> {
    a.or(b).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn wire_pause_state<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let Some(obj) = value.as_object() else {
        return Ok(None);
    };
    Ok(obj
        .get("paused")
        .or_else(|| obj.get("globalPaused"))
        .and_then(Value::as_bool))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RuntimeTasksWire {
    #[serde(alias = "context_window_tokens", deserialize_with = "wire_exact_u64")]
    context_window_tokens: Option<u64>,
    #[serde(alias = "busy_input_mode", deserialize_with = "wire_string")]
    busy_input_mode: Option<String>,
    sandbox_mode: Option<Value>,
    mode: Option<Value>,
    #[serde(alias = "pause_state", deserialize_with = "wire_pause_state")]
    pause_state: Option<bool>,
    #[serde(alias = "restarting_freeze", deserialize_with = "wire_bool")]
    restarting_freeze: Option<bool>,
    #[serde(alias = "default_provider", deserialize_with = "wire_string")]
    default_provider: Option<String>,
    #[serde(alias = "default_model", deserialize_with = "wire_string")]
    default_model: Option<String>,
    #[serde(deserialize_with = "wire_vec_value")]
    providers: Option<Vec<Value>>,
    #[serde(alias = "patrol_jobs", deserialize_with = "wire_vec_value")]
    patrol_jobs: Option<Vec<Value>>,
    #[serde(alias = "pending_timers", deserialize_with = "wire_vec_value")]
    pending_timers: Option<Vec<Value>>,
    tasks: Option<Value>,
    #[serde(alias = "active_tasks")]
    active_tasks: Option<Value>,
    #[serde(alias = "tasks_version", deserialize_with = "wire_exact_u64")]
    tasks_version: Option<u64>,
    #[serde(alias = "tasks_has_more", deserialize_with = "wire_bool")]
    tasks_has_more: Option<bool>,
    #[serde(alias = "tasks_total", deserialize_with = "wire_exact_u64")]
    tasks_total: Option<u64>,
}

pub(crate) struct RuntimeTasksHydration {
    pub(crate) context_window_tokens: Option<u64>,
    pub(crate) busy_input_mode: Option<String>,
    pub(crate) sandbox_mode: Option<String>,
    pub(crate) global_paused: Option<bool>,
    pub(crate) restarting_freeze: Option<bool>,
    pub(crate) default_provider: Option<String>,
    pub(crate) default_model: Option<String>,
    pub(crate) providers: Option<Vec<Value>>,
    pub(crate) patrol_jobs: Option<Vec<Value>>,
    pub(crate) pending_timers: Option<Vec<Value>>,
    pub(crate) task_items: Option<Vec<Value>>,
    pub(crate) is_active_slice: bool,
    pub(crate) tasks_version: Option<u64>,
    pub(crate) truncated_task_page: bool,
}

pub(crate) fn parse_runtime_tasks_hydration(val: &Value) -> RuntimeTasksHydration {
    let wire: RuntimeTasksWire = serde_json::from_value(val.clone()).unwrap_or_default();
    let sandbox_mode = wire
        .sandbox_mode
        .as_ref()
        .or(wire.mode.as_ref())
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let is_active_slice = wire.tasks.is_none() && wire.active_tasks.is_some();
    let task_items = wire
        .tasks
        .as_ref()
        .or(wire.active_tasks.as_ref())
        .and_then(Value::as_array)
        .cloned();
    let truncated_task_page = task_items.as_ref().is_some_and(|items| {
        wire.tasks_has_more.unwrap_or(false)
            || wire
                .tasks_total
                .is_some_and(|total| total > items.len() as u64)
    });
    RuntimeTasksHydration {
        context_window_tokens: wire.context_window_tokens,
        busy_input_mode: wire.busy_input_mode,
        sandbox_mode,
        global_paused: wire.pause_state,
        restarting_freeze: wire.restarting_freeze,
        default_provider: wire.default_provider,
        default_model: wire.default_model,
        providers: wire.providers,
        patrol_jobs: wire.patrol_jobs,
        pending_timers: wire.pending_timers,
        task_items,
        is_active_slice,
        tasks_version: wire.tasks_version,
        truncated_task_page,
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PatrolJobWire {
    #[serde(alias = "job_id", deserialize_with = "wire_string")]
    job_id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    name: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    status: Option<String>,
    #[serde(alias = "last_outcome", deserialize_with = "wire_string")]
    last_outcome: Option<String>,
    #[serde(deserialize_with = "wire_bool")]
    enabled: Option<bool>,
    #[serde(alias = "project_id", deserialize_with = "wire_string")]
    project_id: Option<String>,
    #[serde(alias = "interval_secs", deserialize_with = "wire_exact_u64")]
    interval_secs: Option<u64>,
}

pub(crate) struct PatrolJobHydration {
    pub(crate) job_id: Option<String>,
    pub(crate) name: String,
    pub(crate) status: String,
    pub(crate) enabled: bool,
    pub(crate) project_id: String,
    pub(crate) interval_secs: Option<u64>,
}

pub(crate) fn parse_patrol_jobs(pjobs: &[Value]) -> Vec<PatrolJobHydration> {
    pjobs
        .iter()
        .filter_map(|j| serde_json::from_value::<PatrolJobWire>(j.clone()).ok())
        .map(|j| {
            let id = j.id;
            PatrolJobHydration {
            job_id: pick_trimmed(j.job_id, None).or(pick_trimmed(id.clone(), None)),
            name: pick_trimmed(j.name, id).unwrap_or_else(|| "定时巡检".to_string()),
            status: pick_trimmed(j.status, j.last_outcome).unwrap_or_else(|| "active".to_string()),
            enabled: j.enabled.unwrap_or(true),
            project_id: j.project_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                .unwrap_or_else(|| "global".to_string()),
            interval_secs: j.interval_secs,
            }
        })
        .collect()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PendingTimerWire {
    #[serde(alias = "holder_agent", deserialize_with = "wire_string")]
    holder_agent: Option<String>,
    #[serde(alias = "project_id", deserialize_with = "wire_string")]
    project_id: Option<String>,
}

pub(crate) fn parse_pending_timer_projects(timers: &[Value]) -> Vec<String> {
    timers
        .iter()
        .filter_map(|t| serde_json::from_value::<PendingTimerWire>(t.clone()).ok())
        .map(|t| {
            let holder = t.holder_agent.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_default();
            let pid = pick_trimmed(t.project_id, None)
                .unwrap_or_else(|| ha_types::project_id_from_agent_key(&holder).to_string());
            let clean = pid.trim();
            if clean.is_empty() { "global".to_string() } else { clean.to_string() }
        })
        .collect()
}

pub(crate) struct PatrolJobsPayload {
    pub(crate) jobs: Option<Vec<Value>>,
    pub(crate) has_events: bool,
}

pub(crate) fn parse_patrol_jobs_payload(val: &Value) -> PatrolJobsPayload {
    let jobs = val
        .get("jobs")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
        .cloned();
    PatrolJobsPayload {
        jobs,
        has_events: val.get("events").is_some(),
    }
}

/* ---------------- Workspaces ---------------- */

fn wire_exact_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_u64())
}

fn wire_exact_u32<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_u64().and_then(|n| u32::try_from(n).ok()))
}

fn path_basename(path: &str) -> &str {
    path.rsplit(|c| c == '/' || c == '\\')
        .find(|seg| !seg.is_empty())
        .unwrap_or("")
}

fn clean_wire_project_name(raw: &str, locked: bool) -> String {
    if locked {
        return raw.to_string();
    }
    raw.strip_suffix("项目").map(str::trim).unwrap_or(raw).to_string()
}

fn first_present_value_str<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a str> {
    a.or(b).and_then(Value::as_str)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WorkspaceProjectWire {
    #[serde(deserialize_with = "wire_string")]
    id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    name: Option<String>,
    #[serde(alias = "name_locked", deserialize_with = "wire_bool")]
    name_locked: Option<bool>,
    #[serde(deserialize_with = "wire_string")]
    cwd: Option<String>,
    #[serde(deserialize_with = "wire_bool")]
    paused: Option<bool>,
    #[serde(alias = "high_concurrency", deserialize_with = "wire_bool")]
    high_concurrency: Option<bool>,
    #[serde(alias = "max_concurrency", deserialize_with = "wire_exact_u32")]
    max_concurrency: Option<u32>,
    #[serde(alias = "berserk_mode", deserialize_with = "wire_bool")]
    berserk_mode: Option<bool>,
    #[serde(alias = "auto_dispatch_bugs_enabled", deserialize_with = "wire_bool")]
    auto_dispatch_bugs_enabled: Option<bool>,
    #[serde(alias = "auto_dispatch_idle_threshold", deserialize_with = "wire_exact_u32")]
    auto_dispatch_idle_threshold: Option<u32>,
    #[serde(alias = "auto_dispatch_cooldown_secs", deserialize_with = "wire_exact_u64")]
    auto_dispatch_cooldown_secs: Option<u64>,
    agents: Option<Value>,
    #[serde(alias = "is_self_source", deserialize_with = "wire_bool")]
    is_self_source: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WorkspaceWire {
    #[serde(deserialize_with = "wire_string")]
    id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    name: Option<String>,
    machine_id: Option<Value>,
    machine_name: Option<Value>,
    #[serde(deserialize_with = "wire_string")]
    cwd: Option<String>,
    #[serde(deserialize_with = "wire_vec_value")]
    projects: Option<Vec<Value>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TopProjectWire {
    #[serde(deserialize_with = "wire_string")]
    id: Option<String>,
    #[serde(alias = "workspace_id", deserialize_with = "wire_string")]
    workspace_id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    name: Option<String>,
    #[serde(alias = "name_locked", deserialize_with = "wire_bool")]
    name_locked: Option<bool>,
    #[serde(deserialize_with = "wire_string")]
    cwd: Option<String>,
    #[serde(deserialize_with = "wire_bool")]
    paused: Option<bool>,
    #[serde(alias = "high_concurrency", deserialize_with = "wire_bool")]
    high_concurrency: Option<bool>,
    #[serde(alias = "max_concurrency", deserialize_with = "wire_exact_u32")]
    max_concurrency: Option<u32>,
    #[serde(alias = "berserk_mode", deserialize_with = "wire_bool")]
    berserk_mode: Option<bool>,
    #[serde(alias = "auto_dispatch_bugs_enabled", deserialize_with = "wire_bool")]
    auto_dispatch_bugs_enabled: Option<bool>,
    #[serde(alias = "auto_dispatch_idle_threshold", deserialize_with = "wire_exact_u32")]
    auto_dispatch_idle_threshold: Option<u32>,
    #[serde(alias = "auto_dispatch_cooldown_secs", deserialize_with = "wire_exact_u64")]
    auto_dispatch_cooldown_secs: Option<u64>,
    agents: Option<Value>,
    #[serde(alias = "is_self_source", deserialize_with = "wire_bool")]
    is_self_source: Option<bool>,
    machine_id: Option<Value>,
    machine_name: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct GlobalProjectWire {
    #[serde(deserialize_with = "wire_string")]
    id: Option<String>,
    agents: Option<Value>,
}

pub(crate) struct GlobalProjectHydration {
    pub(crate) agents: Vec<AgentSessionEntry>,
}

pub(crate) struct WorkspaceProjectHydration {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) raw_name: String,
    pub(crate) workspace_id: String,
    pub(crate) workspace_group: String,
    pub(crate) host_id: String,
    pub(crate) cwd: String,
    pub(crate) paused: bool,
    pub(crate) high_concurrency: bool,
    pub(crate) max_concurrency: u32,
    pub(crate) berserk_mode: bool,
    pub(crate) auto_dispatch_bugs_enabled: bool,
    pub(crate) auto_dispatch_idle_threshold: u32,
    pub(crate) auto_dispatch_cooldown_secs: u64,
    pub(crate) explicit_agent_key: String,
    pub(crate) is_self_source: bool,
    pub(crate) agents: Vec<AgentSessionEntry>,
}

pub(crate) struct WorkspacesHydration {
    pub(crate) global_projects: Option<Vec<GlobalProjectHydration>>,
    pub(crate) workspaces: Option<Vec<WorkspaceEntryRow>>,
    pub(crate) projects: Vec<WorkspaceProjectHydration>,
    pub(crate) self_source_repo_path: Option<String>,
}

fn finish_project_agents(
    id: &str,
    agents_val: Option<&Value>,
) -> (Vec<AgentSessionEntry>, String) {
    let mut agents = parse_agent_entries(id, agents_val);
    let explicit_agent_key = agents
        .iter()
        .find(|a| a.role == "explicit")
        .map(|a| a.key.clone())
        .unwrap_or_else(|| format!("{id}:explicit"));
    if agents.is_empty() {
        agents.push(AgentSessionEntry {
            key: explicit_agent_key.clone(),
            role: "explicit".to_string(),
            name: "交互主 Agent".to_string(),
            project_id: id.to_string(),
        });
    }
    (agents, explicit_agent_key)
}

fn nested_project_hydration(
    idx: usize,
    p: &WorkspaceProjectWire,
    ws_id: &str,
    ws_name: &str,
    ws_group_name: &str,
    ws_cwd: &str,
    host_id: &str,
) -> Option<WorkspaceProjectHydration> {
    let id = p.id.as_deref().unwrap_or("").trim().to_string();
    if id.is_empty() {
        return None;
    }
    let raw_name = p.name.as_deref().unwrap_or("").trim().to_string();
    let name_locked = p.name_locked.unwrap_or(false);
    let clean_name = clean_wire_project_name(&raw_name, name_locked);
    let cwd = p
        .cwd
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ws_cwd)
        .to_string();
    let cwd_base = path_basename(&cwd);
    let first_label = if !ws_name.is_empty() {
        ws_name.to_string()
    } else if !clean_name.is_empty() {
        clean_name.clone()
    } else if !cwd_base.is_empty() {
        cwd_base.to_string()
    } else {
        id.clone()
    };
    let rest_label = if !clean_name.is_empty() {
        clean_name
    } else if !ws_name.is_empty() {
        ws_name.to_string()
    } else if !cwd_base.is_empty() {
        cwd_base.to_string()
    } else {
        id.clone()
    };
    let name = if idx == 0 && !name_locked {
        first_label
    } else {
        rest_label
    };
    let (agents, explicit_agent_key) = finish_project_agents(&id, p.agents.as_ref());
    Some(WorkspaceProjectHydration {
        id,
        name,
        raw_name,
        workspace_id: ws_id.to_string(),
        workspace_group: ws_group_name.to_string(),
        host_id: host_id.to_string(),
        cwd,
        paused: p.paused.unwrap_or(false),
        high_concurrency: p.high_concurrency.unwrap_or(false),
        max_concurrency: p.max_concurrency.unwrap_or(4),
        berserk_mode: p.berserk_mode.unwrap_or(false),
        auto_dispatch_bugs_enabled: p.auto_dispatch_bugs_enabled.unwrap_or(false),
        auto_dispatch_idle_threshold: p.auto_dispatch_idle_threshold.unwrap_or(10),
        auto_dispatch_cooldown_secs: p.auto_dispatch_cooldown_secs.unwrap_or(300),
        explicit_agent_key,
        is_self_source: p.is_self_source.unwrap_or(false),
        agents,
    })
}

fn top_project_hydration(
    p: &TopProjectWire,
    workspaces: &[WorkspaceEntryRow],
    existing_ids: &[String],
) -> Option<WorkspaceProjectHydration> {
    let id = p.id.as_deref().unwrap_or("").trim().to_string();
    if id.is_empty() || existing_ids.iter().any(|existing| existing == &id) {
        return None;
    }
    let ws_id_ref = p.workspace_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("");
    let matched_ws = workspaces.iter().find(|w| w.id == ws_id_ref);
    let ws_group_name = matched_ws
        .map(|w| w.name.clone())
        .unwrap_or_else(|| "默认工作区".to_string());
    let fallback_cwd = matched_ws.map(|w| w.cwd.as_str()).unwrap_or("");
    let raw_name = p.name.as_deref().unwrap_or("").trim().to_string();
    let name_locked = p.name_locked.unwrap_or(false);
    let clean_name = clean_wire_project_name(&raw_name, name_locked);
    let cwd = p
        .cwd
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_cwd)
        .to_string();
    let cwd_base = path_basename(&cwd);
    let name = if !clean_name.is_empty() {
        clean_name
    } else if !cwd_base.is_empty() {
        cwd_base.to_string()
    } else {
        id.clone()
    };
    let host_id = first_present_value_str(p.machine_id.as_ref(), p.machine_name.as_ref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("local")
        .to_string();
    let (agents, explicit_agent_key) = finish_project_agents(&id, p.agents.as_ref());
    Some(WorkspaceProjectHydration {
        id,
        name,
        raw_name,
        workspace_id: matched_ws
            .map(|w| w.id.clone())
            .unwrap_or_else(|| ws_id_ref.to_string()),
        workspace_group: ws_group_name,
        host_id,
        cwd,
        paused: p.paused.unwrap_or(false),
        high_concurrency: p.high_concurrency.unwrap_or(false),
        max_concurrency: p.max_concurrency.unwrap_or(4),
        berserk_mode: p.berserk_mode.unwrap_or(false),
        auto_dispatch_bugs_enabled: p.auto_dispatch_bugs_enabled.unwrap_or(false),
        auto_dispatch_idle_threshold: p.auto_dispatch_idle_threshold.unwrap_or(10),
        auto_dispatch_cooldown_secs: p.auto_dispatch_cooldown_secs.unwrap_or(300),
        explicit_agent_key,
        is_self_source: p.is_self_source.unwrap_or(false),
        agents,
    })
}

pub(crate) fn parse_workspaces_payload(val: &Value) -> WorkspacesHydration {
    #[derive(Debug, Default, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct WorkspacesEnvelope {
        #[serde(alias = "global_projects", deserialize_with = "wire_vec_value")]
        global_projects: Option<Vec<Value>>,
        #[serde(deserialize_with = "wire_vec_value")]
        workspaces: Option<Vec<Value>>,
        #[serde(deserialize_with = "wire_vec_value")]
        projects: Option<Vec<Value>>,
        #[serde(alias = "self_source_repo_path", deserialize_with = "wire_string")]
        self_source_repo_path: Option<String>,
    }
    let envelope: WorkspacesEnvelope = serde_json::from_value(val.clone()).unwrap_or_default();
    let global_projects = envelope.global_projects.map(|arr| {
        arr.iter()
            .filter_map(|gp| serde_json::from_value::<GlobalProjectWire>(gp.clone()).ok())
            .map(|gp| {
                let id = gp.id.unwrap_or_else(|| "global".to_string());
                let agents = parse_agent_entries(&id, gp.agents.as_ref());
                GlobalProjectHydration { agents }
            })
            .collect()
    });
    let Some(ws_values) = envelope.workspaces else {
        return WorkspacesHydration {
            global_projects,
            workspaces: None,
            projects: Vec::new(),
            self_source_repo_path: None,
        };
    };
    let mut workspace_rows = Vec::new();
    let mut projects = Vec::new();
    for ws_value in &ws_values {
        let Ok(ws) = serde_json::from_value::<WorkspaceWire>(ws_value.clone()) else {
            continue;
        };
        let ws_id = ws.id.unwrap_or_else(|| "ws".to_string());
        let ws_name = ws.name.as_deref().map(str::trim).unwrap_or("").to_string();
        let host_id = first_present_value_str(ws.machine_id.as_ref(), ws.machine_name.as_ref())
            .filter(|s| !s.is_empty())
            .unwrap_or("local")
            .to_string();
        let ws_cwd = ws.cwd.unwrap_or_default();
        let ws_cwd_base = path_basename(&ws_cwd);
        let ws_group_name = if !ws_name.is_empty() {
            ws_name.clone()
        } else if !ws_cwd_base.is_empty() {
            ws_cwd_base.to_string()
        } else {
            ws_id.clone()
        };
        workspace_rows.push(WorkspaceEntryRow {
            id: ws_id.clone(),
            name: ws_group_name.clone(),
            cwd: ws_cwd.clone(),
        });
        if let Some(proj_values) = ws.projects {
            for (idx, proj_value) in proj_values.iter().enumerate() {
                let Ok(proj_wire) = serde_json::from_value::<WorkspaceProjectWire>(proj_value.clone())
                else {
                    continue;
                };
                if let Some(project) = nested_project_hydration(
                    idx,
                    &proj_wire,
                    &ws_id,
                    &ws_name,
                    &ws_group_name,
                    &ws_cwd,
                    &host_id,
                ) {
                    projects.push(project);
                }
            }
        }
    }
    let mut existing_ids: Vec<String> = projects.iter().map(|p| p.id.clone()).collect();
    if let Some(top_values) = envelope.projects {
        for top_value in &top_values {
            let Ok(top_wire) = serde_json::from_value::<TopProjectWire>(top_value.clone()) else {
                continue;
            };
            if let Some(project) = top_project_hydration(&top_wire, &workspace_rows, &existing_ids) {
                existing_ids.push(project.id.clone());
                projects.push(project);
            }
        }
    }
    WorkspacesHydration {
        global_projects,
        workspaces: Some(workspace_rows),
        projects,
        self_source_repo_path: clean_opt(envelope.self_source_repo_path),
    }
}

pub(crate) fn apply_workspaces_hydration(
    store: &mut UiV2AppStore,
    hydration: &WorkspacesHydration,
) -> bool {
    if let Some(global_projects) = &hydration.global_projects {
        let mut global_agents = Vec::new();
        for gp in global_projects {
            for a in &gp.agents {
                if a.role == "ceo" {
                    store.ceo_agent_key = a.key.clone();
                }
                global_agents.push(a.clone());
            }
        }
        if !global_agents.is_empty() {
            store.global_agents = global_agents;
        }
    }
    let Some(workspace_rows) = &hydration.workspaces else {
        return false;
    };
    let mut next_projects = Vec::new();
    for project in &hydration.projects {
        let is_local = project.host_id == "local"
            || project.host_id == store.conn.connected_host_id;
        next_projects.push(WorkspaceProjectEntry {
            id: project.id.clone(),
            name: project.name.clone(),
            raw_name: project.raw_name.clone(),
            workspace_id: project.workspace_id.clone(),
            workspace_group: project.workspace_group.clone(),
            host_id: project.host_id.clone(),
            cwd: project.cwd.clone(),
            pinned: is_local,
            paused: project.paused,
            high_concurrency: project.high_concurrency,
            max_concurrency: project.max_concurrency,
            berserk_mode: project.berserk_mode,
            auto_dispatch_bugs_enabled: project.auto_dispatch_bugs_enabled,
            auto_dispatch_idle_threshold: project.auto_dispatch_idle_threshold,
            auto_dispatch_cooldown_secs: project.auto_dispatch_cooldown_secs,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: project.explicit_agent_key.clone(),
            is_self_source: project.is_self_source,
            agents: project.agents.clone(),
        });
    }
    if let Some(path) = &hydration.self_source_repo_path {
        store.self_source_repo_path = Some(path.clone());
    }
    store.workspaces = workspace_rows.clone();
    store.projects = next_projects;
    true
}

/* ---------------- Meta / startup gate / UI state ---------------- */

fn wire_string_vec<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_array().map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }))
}

fn wire_trimmed_string_map<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_object().map(|obj| {
        obj.iter()
            .filter_map(|(k, v)| {
                let val_s = v.as_str()?.trim();
                let key_s = k.trim();
                (!key_s.is_empty() && !val_s.is_empty())
                    .then(|| (key_s.to_string(), val_s.to_string()))
            })
            .collect()
    }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct MetaWire {
    #[serde(alias = "daemonVersion", alias = "daemon_version", deserialize_with = "wire_string")]
    version: Option<String>,
    #[serde(alias = "selfNodeId", alias = "self_node_id", deserialize_with = "wire_string")]
    node_id: Option<String>,
    #[serde(alias = "self_source_repo_path", deserialize_with = "wire_string")]
    self_source_repo_path: Option<String>,
}

pub(crate) struct MetaHydration {
    pub(crate) version: Option<String>,
    pub(crate) node_id: Option<String>,
    pub(crate) self_source_repo_path: Option<String>,
}

pub(crate) fn parse_meta(val: &Value) -> MetaHydration {
    let wire: MetaWire = serde_json::from_value(val.clone()).unwrap_or_default();
    MetaHydration {
        version: clean_opt(wire.version),
        node_id: clean_opt(wire.node_id),
        self_source_repo_path: clean_opt(wire.self_source_repo_path),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StartupGateWire {
    #[serde(deserialize_with = "wire_bool")]
    paused: Option<bool>,
    #[serde(deserialize_with = "wire_string")]
    reason: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    message: Option<String>,
}

pub(crate) fn parse_startup_gate(val: &Value) -> Option<String> {
    let gate = val.get("gate").unwrap_or(val);
    let wire: StartupGateWire = serde_json::from_value(gate.clone()).unwrap_or_default();
    if !wire.paused.unwrap_or(false) {
        return None;
    }
    Some(
        clean_opt(wire.reason)
            .or_else(|| clean_opt(wire.message))
            .unwrap_or_else(|| {
                "检测到频繁重启风暴，守护进程已临时暂停自动推理，请确认是否继续推理。".to_string()
            }),
    )
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct UiStateWire {
    #[serde(alias = "active_project_id", deserialize_with = "wire_string")]
    active_project_id: Option<String>,
    #[serde(alias = "active_agent_key", deserialize_with = "wire_string")]
    active_agent_key: Option<String>,
    #[serde(alias = "active_session_id", deserialize_with = "wire_string")]
    active_session_id: Option<String>,
    #[serde(
        alias = "active_session_by_agent",
        deserialize_with = "wire_trimmed_string_map"
    )]
    active_session_by_agent: Option<BTreeMap<String, String>>,
    #[serde(alias = "active_center_tab", deserialize_with = "wire_string")]
    active_center_tab: Option<String>,
    #[serde(alias = "tech_master_mode_agents", deserialize_with = "wire_string_vec")]
    tech_master_mode_agents: Option<Vec<String>>,
    #[serde(alias = "expanded_history_projects", deserialize_with = "wire_string_vec")]
    expanded_history_projects: Option<Vec<String>>,
    #[serde(alias = "expanded_folds", deserialize_with = "wire_string_vec")]
    expanded_folds: Option<Vec<String>>,
    #[serde(alias = "collapsed_folds", deserialize_with = "wire_string_vec")]
    collapsed_folds: Option<Vec<String>>,
    #[serde(alias = "left_sidebar_collapsed", deserialize_with = "wire_bool")]
    left_sidebar_collapsed: Option<bool>,
}

fn clean_fold_keys(keys: Vec<String>) -> Vec<String> {
    keys.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !UiV2AppStore::is_transient_fold_key(s))
        .collect()
}

pub(crate) struct UiStateHydration {
    pub(crate) active_project_id: Option<String>,
    pub(crate) active_agent_key: Option<String>,
    pub(crate) active_session_id: Option<String>,
    pub(crate) active_session_by_agent: Option<BTreeMap<String, String>>,
    pub(crate) active_center_tab: Option<String>,
    pub(crate) tech_master_mode_agents: Option<std::collections::BTreeSet<String>>,
    pub(crate) expanded_history_projects: Option<std::collections::BTreeSet<String>>,
    pub(crate) expanded_folds: Option<Vec<String>>,
    pub(crate) collapsed_folds: Option<Vec<String>>,
    pub(crate) left_sidebar_collapsed: Option<bool>,
}

pub(crate) fn parse_ui_state(val: &Value) -> UiStateHydration {
    let state_val = val.get("state").unwrap_or(val);
    let wire: UiStateWire = serde_json::from_value(state_val.clone()).unwrap_or_default();
    UiStateHydration {
        active_project_id: clean_opt(wire.active_project_id),
        active_agent_key: clean_opt(wire.active_agent_key),
        active_session_id: clean_opt(wire.active_session_id),
        active_session_by_agent: wire.active_session_by_agent,
        active_center_tab: clean_opt(wire.active_center_tab),
        tech_master_mode_agents: wire.tech_master_mode_agents.map(|arr| {
            arr.iter()
                .filter_map(|s| UiV2AppStore::canonical_interactive_mode_key(s))
                .collect()
        }),
        expanded_history_projects: wire.expanded_history_projects.map(|arr| {
            arr.into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        }),
        expanded_folds: wire.expanded_folds.map(clean_fold_keys),
        collapsed_folds: wire.collapsed_folds.map(clean_fold_keys),
        left_sidebar_collapsed: wire.left_sidebar_collapsed,
    }
}

/* ---------------- Provider configuration ---------------- */

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RoleRoutingSlotWire {
    #[serde(deserialize_with = "wire_string")]
    provider: Option<String>,
    #[serde(alias = "provider_id", deserialize_with = "wire_string")]
    provider_id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    model: Option<String>,
    #[serde(alias = "model_id", deserialize_with = "wire_string")]
    model_id: Option<String>,
    #[serde(deserialize_with = "wire_string")]
    effort: Option<String>,
    #[serde(alias = "reasoning_effort", deserialize_with = "wire_string")]
    reasoning_effort: Option<String>,
    #[serde(alias = "failover_strategy", deserialize_with = "wire_string")]
    failover_strategy: Option<String>,
    #[serde(alias = "fallback_provider", deserialize_with = "wire_string")]
    fallback_provider: Option<String>,
    #[serde(alias = "fallback_model", deserialize_with = "wire_string")]
    fallback_model: Option<String>,
}

impl RoleRoutingSlotWire {
    fn into_slot(self) -> RoleRoutingSlot {
        RoleRoutingSlot {
            provider: clean_default(self.provider.or(self.provider_id)),
            model: clean_default(self.model.or(self.model_id)),
            effort: clean_default(self.effort.or(self.reasoning_effort)),
            failover_strategy: clean_or(self.failover_strategy, "on_failure"),
            fallback_provider: clean_default(self.fallback_provider),
            fallback_model: clean_default(self.fallback_model),
        }
    }
}

fn wire_filtered_map<'de, D, T>(
    deserializer: D,
    empty_when_non_object: bool,
) -> Result<Option<BTreeMap<String, T>>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    let Some(obj) = value.as_object() else {
        return Ok(empty_when_non_object.then(BTreeMap::new));
    };
    let mut map = BTreeMap::new();
    for (key, value) in obj {
        if let Ok(wire) = serde_json::from_value::<T>(value.clone()) {
            map.insert(key.clone(), wire);
        }
    }
    Ok(Some(map))
}

fn wire_role_routing_map<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, RoleRoutingSlotWire>>, D::Error>
where
    D: Deserializer<'de>,
{
    wire_filtered_map(deserializer, true)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ProjectProviderOverrideWire {
    #[serde(alias = "default_provider", deserialize_with = "wire_string")]
    default_provider: Option<String>,
    #[serde(alias = "default_model", deserialize_with = "wire_string")]
    default_model: Option<String>,
    #[serde(alias = "default_fallback_provider", deserialize_with = "wire_string")]
    default_fallback_provider: Option<String>,
    #[serde(alias = "default_fallback_model", deserialize_with = "wire_string")]
    default_fallback_model: Option<String>,
    #[serde(alias = "default_failover_strategy", deserialize_with = "wire_string")]
    default_failover_strategy: Option<String>,
    #[serde(alias = "subagent_defaults", deserialize_with = "wire_role_routing_map")]
    subagent_defaults: Option<BTreeMap<String, RoleRoutingSlotWire>>,
}

impl ProjectProviderOverrideWire {
    fn into_state(self) -> ProjectProviderOverrideState {
        ProjectProviderOverrideState {
            default_provider: clean_default(self.default_provider),
            default_model: clean_default(self.default_model),
            default_fallback_provider: clean_default(self.default_fallback_provider),
            default_fallback_model: clean_default(self.default_fallback_model),
            default_failover_strategy: clean_default(self.default_failover_strategy),
            subagent_defaults: self
                .subagent_defaults
                .unwrap_or_default()
                .into_iter()
                .map(|(role, slot)| (role, slot.into_slot()))
                .collect(),
        }
    }
}

fn wire_project_override_map<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, ProjectProviderOverrideWire>>, D::Error>
where
    D: Deserializer<'de>,
{
    wire_filtered_map(deserializer, false)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ProviderConfigWire {
    #[serde(deserialize_with = "wire_vec_value")]
    pool: Option<Vec<Value>>,
    #[serde(deserialize_with = "wire_vec_value")]
    providers: Option<Vec<Value>>,
    #[serde(alias = "default_provider", deserialize_with = "wire_string")]
    default_provider: Option<String>,
    #[serde(alias = "default_provider_id", deserialize_with = "wire_string")]
    default_provider_id: Option<String>,
    #[serde(alias = "default_model", deserialize_with = "wire_string")]
    default_model: Option<String>,
    #[serde(alias = "default_model_id", deserialize_with = "wire_string")]
    default_model_id: Option<String>,
    #[serde(alias = "default_fallback_provider", deserialize_with = "wire_string")]
    default_fallback_provider: Option<String>,
    #[serde(alias = "default_fallback_model", deserialize_with = "wire_string")]
    default_fallback_model: Option<String>,
    #[serde(alias = "subagent_defaults", deserialize_with = "wire_role_routing_map")]
    subagent_defaults: Option<BTreeMap<String, RoleRoutingSlotWire>>,
    #[serde(alias = "project_overrides", deserialize_with = "wire_project_override_map")]
    project_overrides: Option<BTreeMap<String, ProjectProviderOverrideWire>>,
}

pub(crate) fn hydrate_provider_config_pool(store: &mut UiV2AppStore, val: &Value) {
    let Ok(config) = serde_json::from_value::<ProviderConfigWire>(val.clone()) else {
        return;
    };
    if let Some(entries) = config.pool.or(config.providers) {
        let pool = entries
            .iter()
            .filter_map(parse_provider_pool_entry)
            .collect();
        store.provider_pool = pool;
        store.provider_workbench.ensure_selected(
            &store.provider_pool,
            &store.default_provider_id,
            &store.active_center_tab,
        );
    }
}

pub(crate) fn hydrate_provider_routing_config(store: &mut UiV2AppStore, val: &Value) {
    let Ok(config) = serde_json::from_value::<ProviderConfigWire>(val.clone()) else {
        return;
    };
    if let Some(default_provider) = clean_opt(config.default_provider)
        .or_else(|| clean_opt(config.default_provider_id))
    {
        store.default_provider_id = default_provider;
    }
    if let Some(default_model) =
        clean_opt(config.default_model).or_else(|| clean_opt(config.default_model_id))
    {
        store.default_model_id = default_model;
    }
    if let Some(fallback_provider) = clean_opt(config.default_fallback_provider) {
        store.default_fallback_provider = fallback_provider;
    }
    if let Some(fallback_model) = clean_opt(config.default_fallback_model) {
        store.default_fallback_model = fallback_model;
    }
    if let Some(role_routing) = config.subagent_defaults {
        store.role_routing = role_routing
            .into_iter()
            .map(|(role, slot)| (role, slot.into_slot()))
            .collect();
    }
    if let Some(overrides) = config.project_overrides {
        store.project_provider_overrides = overrides
            .into_iter()
            .map(|(pid, wire)| (pid, wire.into_state()))
            .collect();
    }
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
        let sessions = parse_session_summary_list(&[
            json!({
                "session_id": "main", "sessionTitle": "  Main  ", "updated_at": " 2026-12-29T00:00:00Z "
            }),
            json!({
                "session_id": "task-f2a4936b2f194a1eb17d41f6b276fa55", "sessionTitle": "leaked task"
            }),
        ]);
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

    #[test]
    fn parses_task_snapshot_with_outer_overlays_and_legacy_keys() {
        let snap = project_task_snapshot_value(&json!({
            "attributedProjectId": " proj-outer ",
            "treeEffectiveStatus": "ready_for_review",
            "snapshot": {
                "task_id": "t-1",
                "directive": " ship dto ",
                "agent_key": "proj-outer:explicit",
                "owner_epoch": 4,
                "turn_count": 2,
                "archived": true,
                "subagent_role": "tech_master",
                "stage": "in_progress",
                "depends_on": ["t-0", 7, " "],
                "writeScope": ["crates/ha-ui/src/a.rs", " ", 42],
                "review_receipts": [{ "receipt_id": "r-1", "verdict": "pass" }],
                "error": { "message": "boom", "retryable": true },
                "pending_ask": { "question": "Proceed?", "options": ["yes"] }
            }
        }))
        .expect("snapshot");
        assert_eq!(snap.task_id, "t-1");
        assert_eq!(snap.title, "ship dto");
        assert_eq!(snap.project_id.as_deref(), Some("proj-outer"));
        assert_eq!(snap.agent_key.as_deref(), Some("proj-outer:explicit"));
        assert_eq!(snap.status, TaskStatus::ReadyForReview);
        assert_eq!(snap.owner_epoch, 4);
        assert_eq!(snap.turn_count, 2);
        assert!(snap.archived);
        assert_eq!(snap.depends_on, vec!["t-0".to_string()]);
        assert_eq!(snap.write_scope, vec!["crates/ha-ui/src/a.rs".to_string()]);
        assert_eq!(snap.review_receipts.len(), 1);
        assert_eq!(snap.review_receipts[0].reviewer_task_id, "t-1");
        assert_eq!(snap.error.as_ref().map(|e| e.message.as_str()), Some("boom"));
        assert_eq!(snap.waiting_question.as_deref(), Some("Proceed?"));
        assert_eq!(snap.plan_steps.len(), 0);
    }

    #[test]
    fn parses_task_live_telemetry_with_outer_stats_and_nested_snapshot() {
        let (task_id, tele) = extract_task_live_telemetry(&json!({
            "semanticStage": "executing",
            "lastExecutionAt": "2026-12-29T01:00:00Z",
            "liveStats": {
                "model": "gpt-5.4",
                "provider_id": "rcc",
                "modelCalls": 3.0,
                "tool_calls": 2,
                "input_tokens": 100,
                "outputTokens": 25,
                "lastRequestLatencyMs": 120
            },
            "snapshot": {
                "taskId": "t-1",
                "createdAt": "2026-12-29T00:00:00Z",
                "turnCount": 5
            }
        }))
        .expect("telemetry");
        assert_eq!(task_id, "t-1");
        assert_eq!(tele.semantic_stage, "executing");
        assert_eq!(tele.started_at, "2026-12-29T00:00:00Z");
        assert_eq!(tele.last_activity_at, "2026-12-29T01:00:00Z");
        assert_eq!(tele.model, "gpt-5.4");
        assert_eq!(tele.provider_id, "rcc");
        assert_eq!(tele.model_calls, 5);
        assert_eq!(tele.tool_calls, 2);
        assert_eq!(tele.step_count, 5);
        assert_eq!(tele.total_tokens, 125);
        assert_eq!(tele.last_request_latency_ms, 120);
    }

    #[test]
    fn hydrates_provider_pool_and_routing_through_typed_dto() {
        let mut store = UiV2AppStore::new(1280);
        let payload = json!({
            "providers": [{ "id": "rcc", "models": ["gpt-5.4"] }],
            "defaultProviderId": "rcc",
            "defaultModel": " gpt-5.4 ",
            "default_fallback_provider": "backup",
            "subagentDefaults": {
                "ceo": { "providerId": "rcc", "modelId": "gpt-5.5", "reasoningEffort": "high" }
            },
            "projectOverrides": {
                "p-1": {
                    "default_provider": "p1p",
                    "defaultModel": "p1m",
                    "subagentDefaults": { "worker": { "provider": "wp", "model": "wm" } }
                }
            }
        });
        hydrate_provider_config_pool(&mut store, &payload);
        hydrate_provider_routing_config(&mut store, &payload);
        assert_eq!(store.provider_pool.len(), 1);
        assert_eq!(store.default_provider_id, "rcc");
        assert_eq!(store.default_model_id, "gpt-5.4");
        assert_eq!(store.default_fallback_provider, "backup");
        assert_eq!(store.role_routing["ceo"].provider, "rcc");
        assert_eq!(store.role_routing["ceo"].model, "gpt-5.5");
        assert_eq!(store.role_routing["ceo"].effort, "high");
        assert_eq!(store.role_routing["ceo"].failover_strategy, "on_failure");
        let override_state = &store.project_provider_overrides["p-1"];
        assert_eq!(override_state.default_provider, "p1p");
        assert_eq!(override_state.default_model, "p1m");
        assert_eq!(override_state.subagent_defaults["worker"].model, "wm");
    }

    #[test]
    fn hydrates_meta_startup_gate_and_ui_state_with_aliases() {
        let meta = parse_meta(&json!({
            "daemonVersion": " 1.2.3 ",
            "self_node_id": " n1 ",
            "selfSourceRepoPath": "/repo"
        }));
        assert_eq!(meta.version.as_deref(), Some("1.2.3"));
        assert_eq!(meta.node_id.as_deref(), Some("n1"));
        assert_eq!(meta.self_source_repo_path.as_deref(), Some("/repo"));

        assert_eq!(parse_startup_gate(&json!({"gate": {"paused": false, "reason": "x"}})), None);
        assert_eq!(
            parse_startup_gate(&json!({"gate": {"paused": true, "message": " paused "}})),
            Some("paused".to_string())
        );

        let ui = parse_ui_state(&json!({"state": {
            "active_project_id": " p1 ",
            "activeAgentKey": "ceo",
            "active_session_by_agent": {" ceo ": " s1 ", "": "bad", "w": "  "},
            "expanded_folds": [" a ", "composer_more", "proj_menu:x", ""],
            "leftSidebarCollapsed": true
        }}));
        assert_eq!(ui.active_project_id.as_deref(), Some("p1"));
        assert_eq!(ui.active_agent_key.as_deref(), Some("ceo"));
        assert_eq!(ui.active_session_by_agent.unwrap().get("ceo").map(String::as_str), Some("s1"));
        assert_eq!(ui.expanded_folds, Some(vec!["a".to_string()]));
        assert_eq!(ui.left_sidebar_collapsed, Some(true));
    }

    #[test]
    fn hydrates_workspaces_and_projects_through_typed_dto() {
        let payload = json!({
            "globalProjects": [
                { "id": "global", "agents": [{ "key": "global:ceo", "role": "ceo", "name": "CEO" }] }
            ],
            "workspaces": [{
                "id": "ws1",
                "machine_id": "local",
                "cwd": "/work/repo",
                "projects": [{
                    "id": "p1",
                    "name": "Demo项目",
                    "high_concurrency": true,
                    "max_concurrency": 8,
                    "agents": []
                }]
            }],
            "projects": [{ "id": "p2", "workspaceId": "ws1", "name": "Second", "machineName": "remote" }],
            "self_source_repo_path": "/work/repo"
        });
        let hydration = parse_workspaces_payload(&payload);
        let mut store = UiV2AppStore::new(1280);
        assert!(apply_workspaces_hydration(&mut store, &hydration));
        assert_eq!(store.ceo_agent_key, "global:ceo");
        assert_eq!(store.workspaces.len(), 1);
        assert_eq!(store.workspaces[0].name, "repo");
        assert_eq!(store.projects.len(), 2);
        assert_eq!(store.projects[0].name, "Demo");
        assert_eq!(store.projects[0].raw_name, "Demo项目");
        assert!(store.projects[0].high_concurrency);
        assert_eq!(store.projects[0].max_concurrency, 8);
        assert_eq!(store.projects[0].explicit_agent_key, "p1:explicit");
        assert_eq!(store.projects[1].name, "Second");
        assert_eq!(store.projects[1].workspace_group, "repo");
        assert_eq!(store.projects[1].host_id, "remote");
        assert_eq!(store.self_source_repo_path.as_deref(), Some("/work/repo"));
    }

    #[test]
    fn hydrates_runtime_tasks_and_patrol_timers_through_typed_dto() {
        let payload = json!({
            "contextWindowTokens": 128000,
            "busyInputMode": "queue",
            "sandboxMode": "turbo",
            "pauseState": {"globalPaused": true},
            "restartingFreeze": true,
            "defaultProvider": "rcc",
            "defaultModel": "gpt-5.4",
            "providers": [{"id": "rcc", "models": ["gpt-5.4"]}],
            "patrolJobs": [{
                "jobId": " j1 ",
                "name": "Patrol",
                "lastOutcome": "failed",
                "project_id": " p1 ",
                "intervalSecs": 60
            }],
            "pendingTimers": [{"holderAgent": "p2:ceo"}, {"projectId": "  "}],
            "activeTasks": [{"id": "t1"}],
            "tasksVersion": 7,
            "tasksTotal": 2
        });
        let rt = parse_runtime_tasks_hydration(&payload);
        assert_eq!(rt.context_window_tokens, Some(128000));
        assert_eq!(rt.busy_input_mode.as_deref(), Some("queue"));
        assert_eq!(rt.sandbox_mode.as_deref(), Some("turbo"));
        assert_eq!(rt.global_paused, Some(true));
        assert_eq!(rt.restarting_freeze, Some(true));
        let not_frozen = parse_runtime_tasks_hydration(&json!({"restartingFreeze": false}));
        assert_eq!(not_frozen.restarting_freeze, Some(false));
        assert_eq!(rt.default_provider.as_deref(), Some("rcc"));
        assert_eq!(rt.task_items.as_ref().unwrap().len(), 1);
        assert!(rt.is_active_slice);
        assert!(rt.truncated_task_page);
        assert_eq!(rt.tasks_version, Some(7));

        let jobs = parse_patrol_jobs(rt.patrol_jobs.as_ref().unwrap());
        assert_eq!(jobs[0].job_id.as_deref(), Some("j1"));
        assert_eq!(jobs[0].status, "failed");
        assert_eq!(jobs[0].project_id, "p1");
        assert_eq!(jobs[0].interval_secs, Some(60));

        let timer_projects = parse_pending_timer_projects(rt.pending_timers.as_ref().unwrap());
        assert_eq!(timer_projects[0], "p2");
        assert_eq!(timer_projects[1], "global");

        let patrol_payload = parse_patrol_jobs_payload(&json!({"jobs": [{"id": "a"}], "events": []}));
        assert_eq!(patrol_payload.jobs.unwrap().len(), 1);
        assert!(patrol_payload.has_events);
    }

    #[test]
    fn hydrates_approvals_inbox_through_typed_dto() {
        let payload = json!({
            "tickets": [{
                "ticketId": "T1",
                "project_id": "p1",
                "items": [{
                    "taskId": "t-1",
                    "kind": "permission",
                    "options": ["允许", { "label": "拒绝" }, { "value": " 总允许 " }],
                    "multiSelect": true,
                    "workspaceCwd": " /repo ",
                    "auditAdvice": { "state": "running", "decision": "approve", "summary": "ok" }
                }]
            }],
            "items": [{
                "taskId": "t-2",
                "title": "确认",
                "requires_human": false,
                "currentApprover": "agent",
                "options": [{ "label": " ", "value": "fallback" }]
            }]
        });
        let inbox = parse_approvals_inbox(&payload);
        let tickets = inbox.tickets.unwrap();
        assert_eq!(tickets[0].ticket_id, "T1");
        assert_eq!(tickets[0].project_id, "p1");
        assert_eq!(tickets[0].project_name, "p1");
        let item = &tickets[0].items[0];
        assert_eq!(item.task_id, "t-1");
        assert_eq!(item.raw_kind, "permission");
        assert_eq!(item.options, vec!["允许", "拒绝", "总允许"]);
        assert!(item.multi_select);
        assert_eq!(item.workspace_cwd, "/repo");
        let audit = item.audit_advice.as_ref().unwrap();
        assert_eq!(audit.status, "running");
        assert_eq!(audit.verdict, "approve");
        assert_eq!(audit.advice, "ok");
        let flat = inbox.flat_items.unwrap();
        assert_eq!(flat[0].task_id, "t-2");
        assert_eq!(flat[0].title.as_deref(), Some("确认"));
        assert!(flat[0].has_human_override);
        assert!(flat[0].options.is_empty());
    }

    #[test]
    fn task_status_parse_rejects_missing_or_unknown_without_queued_downgrade() {
        assert!(project_task_snapshot_value(&json!({ "task_id": "t-missing" })).is_none());
        assert!(
            project_task_snapshot_value(&json!({ "task_id": "t-bad", "status": "teleporting" }))
                .is_none()
        );
        let alias = project_task_snapshot_value(&json!({
            "task_id": "t-alias",
            "status": " ReadyForReview "
        }))
        .expect("alias status");
        assert_eq!(alias.status, TaskStatus::ReadyForReview);
        let fallback = project_task_snapshot_value(&json!({
            "task_id": "t-fallback",
            "treeEffectiveStatus": "bogus",
            "status": "running"
        }))
        .expect("valid fallback status");
        assert_eq!(fallback.status, TaskStatus::Running);
    }

    #[test]
    fn plan_step_status_uses_wire_table_and_drops_unknown_or_missing_status() {
        let steps = parse_plan_steps_value(&json!({
            "plan_steps": [
                { "title": "a", "status": "inprogress" },
                { "title": "b", "status": "completed" },
                { "title": "c", "status": "teleporting" },
                { "title": "d" },
                { "title": "e", "status": "in_progress" }
            ]
        }));
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].status, PlanStepStatus::InProgress);
        assert_eq!(steps[1].status, PlanStepStatus::Done);
        assert_eq!(steps[2].status, PlanStepStatus::InProgress);
    }
}
