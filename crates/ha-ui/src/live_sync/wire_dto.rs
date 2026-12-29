//! Strongly typed wire DTOs for tolerant live-sync hydration payloads.
//!
//! Hydration accepts both camelCase and legacy snake_case keys plus partial
//! payloads; these DTOs centralize alias/default normalization so chip-pure
//! hydration modules only map typed values into UI store models.

use crate::store::{
    AgentSessionEntry, ChatSessionSummary, ProjectProviderOverrideState, ProviderPoolOption,
    RoleRoutingSlot, TaskLiveTelemetry, UiV2AppStore,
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
    #[serde(deserialize_with = "wire_error")]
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
    let status_raw = clean_opt(overlay.tree_effective_status)
        .or_else(|| clean_opt(overlay.status))
        .or_else(|| clean_opt(wire.status));
    let status = status_raw
        .as_deref()
        .map(super::hydrate::parse_task_status_str)
        .unwrap_or(TaskStatus::Queued);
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
                status: parse_plan_step_status(step.status.as_deref().unwrap_or("pending")),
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
            .and_then(super::hydrate::parse_task_stage_str),
        resume_checkpoint_id: None,
        participants: Vec::new(),
        progress_note: clean_opt(wire.progress_note),
        closed_by: None,
        closed_at: clean_opt(wire.closed_at),
        requires_creator_close: false,
        subagent_role: clean_opt(wire.subagent_role)
            .as_deref()
            .and_then(super::hydrate::parse_subagent_role_str),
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
        write_scope: Vec::new(),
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
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TelemetryWire {
    #[serde(alias = "task_id", deserialize_with = "wire_string")]
    task_id: Option<String>,
    #[serde(alias = "semantic_stage", deserialize_with = "wire_string")]
    semantic_stage: Option<String>,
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
        },
    ))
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
        .filter(|s| !s.is_empty() && s != "composer_more" && !s.starts_with("proj_menu:"))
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

fn wire_role_routing_map<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, RoleRoutingSlotWire>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let Some(obj) = value.as_object() else {
        return Ok(Some(BTreeMap::new()));
    };
    let mut map = BTreeMap::new();
    for (role, slot) in obj {
        if let Ok(wire) = serde_json::from_value::<RoleRoutingSlotWire>(slot.clone()) {
            map.insert(role.clone(), wire);
        }
    }
    Ok(Some(map))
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
    let value = Value::deserialize(deserializer)?;
    let Some(obj) = value.as_object() else {
        return Ok(None);
    };
    let mut map = BTreeMap::new();
    for (pid, pval) in obj {
        if let Ok(wire) = serde_json::from_value::<ProjectProviderOverrideWire>(pval.clone()) {
            map.insert(pid.clone(), wire);
        }
    }
    Ok(Some(map))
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
}
