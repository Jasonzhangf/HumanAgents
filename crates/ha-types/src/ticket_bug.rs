use crate::RemoteTicketOrigin;
use serde::{Deserialize, Serialize};

/// Sender-attested facts that bind a cross-machine engineering return to the
/// sender's current execution and the report file it actually validated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteDeliveryProof {
    pub task_id: String,
    pub delivery_version: u64,
    pub review_report_path: String,
    pub review_report_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketStatus {
    Open,
    Triaged,
    InProgress,
    Resolved,
    Rejected,
    /// Fail-closed state for any unrecognized/corrupted persisted ticket status.
    #[serde(other)]
    Unknown,
}

impl TicketStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Resolved | Self::Rejected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugKind {
    Bug,
    Feature,
}

// @table:protocols id=ha_types.bug_kind_alias object=BugKind direction=inbound protocol=bug-kind-alias
const BUG_KIND_ALIAS_TABLE: &[(&str, BugKind)] = &[
    ("feature", BugKind::Feature),
    ("feat", BugKind::Feature),
    ("req", BugKind::Feature),
    ("requirement", BugKind::Feature),
    ("enhancement", BugKind::Feature),
];

impl BugKind {
    pub fn parse_loose(raw: &str) -> Self {
        crate::table_match::find_alias_ci(
            BUG_KIND_ALIAS_TABLE,
            raw,
            "BUG_KIND_ALIAS_TABLE must have unique aliases",
        )
        .unwrap_or(Self::Bug)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Feature => "feature",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugStatus {
    Open,
    InProgress,
    Reopened,
    Resolved,
    Closed,
    /// Fail-closed state for any unrecognized/corrupted persisted bug status.
    #[serde(other)]
    Unknown,
}

// @table:protocols id=ha_types.bug_status_alias object=BugStatus direction=inbound protocol=bug-status-alias
const BUG_STATUS_ALIAS_TABLE: &[(&str, BugStatus)] = &[
    ("open", BugStatus::Open),
    ("in_progress", BugStatus::InProgress),
    ("in-progress", BugStatus::InProgress),
    ("fixing", BugStatus::InProgress),
    ("reopened", BugStatus::Reopened),
    ("reopen", BugStatus::Reopened),
    ("resolved", BugStatus::Resolved),
    ("fixed", BugStatus::Resolved),
    ("closed", BugStatus::Closed),
    ("done", BugStatus::Closed),
];

impl BugStatus {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            BUG_STATUS_ALIAS_TABLE,
            raw,
            "BUG_STATUS_ALIAS_TABLE must have unique aliases",
        )
    }

    pub fn is_closed_like(&self) -> bool {
        matches!(self, Self::Resolved | Self::Closed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugRecord {
    pub bug_id: String,
    pub project_id: String,
    pub kind: BugKind,
    pub title: String,
    pub description: String,
    pub status: BugStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub reopen_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_at: Option<String>,
    #[serde(default)]
    pub discarded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_ticket_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default)]
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketRecord {
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_ticket_id: Option<String>,
    pub project_id: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub status: TicketStatus,
    pub assignee_agent_key: String,
    pub from_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_origin: Option<RemoteTicketOrigin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bug_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_receipts: Vec<crate::ReviewReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_delivery_outcome: Option<crate::DeliveryOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_report_idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_report_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_delivery_proof: Option<RemoteDeliveryProof>,
    pub created_at: String,
    pub updated_at: String,
}

// @table:protocols id=ha_types.bug_severity_alias object=BugSeverity direction=inbound protocol=bug-severity-alias
const BUG_SEVERITY_ALIAS_TABLE: &[(&str, (&str, bool))] = &[
    ("P0", ("P0", true)),
    ("CRITICAL", ("P0", true)),
    ("S0", ("P0", true)),
    ("P1", ("P1", true)),
    ("HIGH", ("P1", true)),
    ("S1", ("P1", true)),
    ("P2", ("P2", false)),
    ("MEDIUM", ("P2", false)),
    ("S2", ("P2", false)),
    ("P3", ("P3", false)),
    ("LOW", ("P3", false)),
    ("S3", ("P3", false)),
];

pub fn normalize_bug_severity(raw: Option<&str>) -> String {
    raw.and_then(|value| {
        crate::table_match::find_alias_ci(
            BUG_SEVERITY_ALIAS_TABLE,
            value,
            "BUG_SEVERITY_ALIAS_TABLE must have unique aliases",
        )
    })
    .map(|(canonical, _)| canonical)
    .unwrap_or("P2")
    .to_string()
}

pub fn is_blocking_bug_severity(severity: Option<&str>) -> bool {
    severity
        .and_then(|value| {
            crate::table_match::find_alias_ci(
                BUG_SEVERITY_ALIAS_TABLE,
                value,
                "BUG_SEVERITY_ALIAS_TABLE must have unique aliases",
            )
        })
        .is_some_and(|(_, blocking)| blocking)
}
