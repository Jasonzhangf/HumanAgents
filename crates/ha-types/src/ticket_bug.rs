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

// @table:protocols id=ha_types.bug_kind_alias object=BugKind direction=inbound
const BUG_KIND_ALIAS_TABLE: &[(&str, BugKind)] = &[
    ("feature", BugKind::Feature),
    ("feat", BugKind::Feature),
    ("req", BugKind::Feature),
    ("requirement", BugKind::Feature),
    ("enhancement", BugKind::Feature),
];

impl BugKind {
    pub fn parse_loose(raw: &str) -> Self {
        let trimmed = raw.trim();
        appsdk_table_engine::find_rule(BUG_KIND_ALIAS_TABLE, |(alias, _)| {
            alias.eq_ignore_ascii_case(trimmed)
        })
        .expect("BUG_KIND_ALIAS_TABLE must have unique aliases")
        .map(|&(_, kind)| kind)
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

// @table:protocols id=ha_types.bug_status_alias object=BugStatus direction=inbound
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
        let trimmed = raw.trim();
        appsdk_table_engine::find_rule(BUG_STATUS_ALIAS_TABLE, |(alias, _)| {
            alias.eq_ignore_ascii_case(trimmed)
        })
        .expect("BUG_STATUS_ALIAS_TABLE must have unique aliases")
        .map(|&(_, status)| status)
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

// @table:protocols id=ha_types.bug_severity_alias object=BugSeverity direction=inbound
const BUG_SEVERITY_ALIAS_TABLE: &[(&str, &str)] = &[
    ("P0", "P0"),
    ("CRITICAL", "P0"),
    ("S0", "P0"),
    ("P1", "P1"),
    ("HIGH", "P1"),
    ("S1", "P1"),
    ("P2", "P2"),
    ("MEDIUM", "P2"),
    ("S2", "P2"),
    ("P3", "P3"),
    ("LOW", "P3"),
    ("S3", "P3"),
];

pub fn normalize_bug_severity(raw: Option<&str>) -> String {
    let Some(trimmed) = raw.map(str::trim) else {
        return "P2".to_string();
    };
    appsdk_table_engine::find_rule(BUG_SEVERITY_ALIAS_TABLE, |(alias, _)| {
        alias.eq_ignore_ascii_case(trimmed)
    })
    .expect("BUG_SEVERITY_ALIAS_TABLE must have unique aliases")
    .map(|&(_, canonical)| canonical)
    .unwrap_or("P2")
    .to_string()
}

pub fn is_blocking_bug_severity(severity: Option<&str>) -> bool {
    matches!(normalize_bug_severity(severity).as_str(), "P0" | "P1")
}
