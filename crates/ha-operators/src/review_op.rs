use crate::fsm::{
    format_agent_error, lookup_admission_by_task_kind, lookup_admission_by_wire_kind,
    AgentErrorCode, DispatchReviewPolicy,
};
use ha_types::{
    DeliveryOutcome, ReviewReceipt, SubagentRole, TaskKind, TaskSnapshot, TaskStage,
    MAX_REVIEW_REJECT_ROUNDS,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use crate::table_rows::{matching, ordered, select};

/// Minimum byte length of a real standalone Markdown review report file (rejects empty/stub files).
pub const MIN_REVIEW_REPORT_BYTES: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewGateRequirement {
    Exempt,
    RequireStandaloneMdReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewGateFacts {
    pub skips_gate_by_kind: bool,
    pub requires_gate_by_kind: bool,
    pub is_explicit_or_ceo_root: bool,
    pub has_own_write_scope_or_file_changes: bool,
    pub has_non_exempt_engineering_child: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewGatePolicyRule {
    pub skips_gate_by_kind: Option<bool>,
    pub requires_gate_by_kind: Option<bool>,
    pub is_explicit_or_ceo_root: Option<bool>,
    pub has_own_write_scope_or_file_changes: Option<bool>,
    pub has_non_exempt_engineering_child: Option<bool>,
    pub requirement: ReviewGateRequirement,
    pub reason: &'static str,
}

/// @table:decisions object=ReviewGatePolicy module=review_op
/// Single authoritative table deciding whether a task requires an independent Reviewer
/// `ReviewReceipt(verdict="ok")` + standalone `.md` report before acceptance/close.
/// Rows use explicit precedence: exempt kind, required kind, engineering child, changed executor, then exemption.
pub const REVIEW_GATE_POLICY_TABLE: &[ReviewGatePolicyRule] = &[
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(true),
        requires_gate_by_kind: None,
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: None,
        has_non_exempt_engineering_child: None,
        requirement: ReviewGateRequirement::Exempt,
        reason: "simple/fast/search/discussion 类型任务豁免独立 .md 审查门禁",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(true),
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: None,
        has_non_exempt_engineering_child: None,
        requirement: ReviewGateRequirement::RequireStandaloneMdReview,
        reason: "coding/debug/work 工程任务必须经独立 Reviewer 签发 .md 审查回执",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(false),
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: None,
        has_non_exempt_engineering_child: Some(true),
        requirement: ReviewGateRequirement::RequireStandaloneMdReview,
        reason: "存在非豁免工程子任务，必须校验其独立 .md 审查回执",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(false),
        is_explicit_or_ceo_root: Some(false),
        has_own_write_scope_or_file_changes: Some(true),
        has_non_exempt_engineering_child: Some(false),
        requirement: ReviewGateRequirement::RequireStandaloneMdReview,
        reason: "执行层任务存在写域或文件改动，必须经独立 Reviewer 签发 .md 审查回执",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(false),
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: None,
        has_non_exempt_engineering_child: Some(false),
        requirement: ReviewGateRequirement::Exempt,
        reason: "只读核验、显式编排根任务或仅含 fast/simple 子任务，无需独立 .md 审查报告",
    },
];

pub fn evaluate_review_gate_requirement(
    facts: ReviewGateFacts,
) -> Result<ReviewGateRequirement, String> {
    let matches_opt = |rule_val: Option<bool>, actual: bool| rule_val.map_or(true, |v| v == actual);
    ordered(REVIEW_GATE_POLICY_TABLE, |r| {
        matches_opt(r.skips_gate_by_kind, facts.skips_gate_by_kind)
            && matches_opt(r.requires_gate_by_kind, facts.requires_gate_by_kind)
            && matches_opt(r.is_explicit_or_ceo_root, facts.is_explicit_or_ceo_root)
            && matches_opt(
                r.has_own_write_scope_or_file_changes,
                facts.has_own_write_scope_or_file_changes,
            )
            && matches_opt(
                r.has_non_exempt_engineering_child,
                facts.has_non_exempt_engineering_child,
            )
    })
    .map(|r| r.requirement)
    .ok_or_else(|| "REVIEW_GATE_POLICY_TABLE decision rejected: no matching row".to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchReviewPolicySource {
    CanonicalKind,
    TicketKind,
    TaskKind,
    Exempt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DispatchReviewPolicySourceRule {
    has_canonical_kind: Option<bool>,
    has_ticket_kind: Option<bool>,
    has_task_kind: Option<bool>,
    source: DispatchReviewPolicySource,
}

// @table:decisions object=DispatchReviewPolicySource module=review_op
// Source precedence is explicit: canonical dispatch kind, then Ticket kind, then Task kind.
const DISPATCH_REVIEW_POLICY_SOURCE_TABLE: &[DispatchReviewPolicySourceRule] = &[
    DispatchReviewPolicySourceRule {
        has_canonical_kind: Some(true),
        has_ticket_kind: None,
        has_task_kind: None,
        source: DispatchReviewPolicySource::CanonicalKind,
    },
    DispatchReviewPolicySourceRule {
        has_canonical_kind: Some(false),
        has_ticket_kind: Some(true),
        has_task_kind: None,
        source: DispatchReviewPolicySource::TicketKind,
    },
    DispatchReviewPolicySourceRule {
        has_canonical_kind: Some(false),
        has_ticket_kind: Some(false),
        has_task_kind: Some(true),
        source: DispatchReviewPolicySource::TaskKind,
    },
    DispatchReviewPolicySourceRule {
        has_canonical_kind: Some(false),
        has_ticket_kind: Some(false),
        has_task_kind: Some(false),
        source: DispatchReviewPolicySource::Exempt,
    },
];

/// Evaluates dispatch review policy from Direction A's `SWARM_DISPATCH_ADMISSION_TABLE`.
pub fn resolve_dispatch_review_policy(
    canonical_dispatch_kind: Option<&str>,
    task_kind: Option<TaskKind>,
    ticket_kind: Option<&str>,
) -> Result<DispatchReviewPolicy, String> {
    let canonical = canonical_dispatch_kind
        .map(|kind| {
            lookup_admission_by_wire_kind(kind).ok_or_else(|| {
                format!("dispatch review policy rejected: unknown canonical kind `{kind}`")
            })
        })
        .transpose()?;
    let ticket = ticket_kind
        .map(|kind| {
            lookup_admission_by_wire_kind(kind).ok_or_else(|| {
                format!("dispatch review policy rejected: unknown Ticket kind `{kind}`")
            })
        })
        .transpose()?;
    let task = task_kind.map(lookup_admission_by_task_kind);
    let has_canonical_kind = canonical.is_some();
    let has_ticket_kind = ticket.is_some();
    let has_task_kind = task.is_some();
    let matches_opt = |expected: Option<bool>, actual: bool| expected.map_or(true, |v| v == actual);
    let source = ordered(DISPATCH_REVIEW_POLICY_SOURCE_TABLE, |rule| {
        matches_opt(rule.has_canonical_kind, has_canonical_kind)
            && matches_opt(rule.has_ticket_kind, has_ticket_kind)
            && matches_opt(rule.has_task_kind, has_task_kind)
    })
    .ok_or_else(|| {
        "DISPATCH_REVIEW_POLICY_SOURCE_TABLE decision rejected: no matching row".to_string()
    })?;
    match source.source {
        DispatchReviewPolicySource::CanonicalKind => canonical
            .map(|row| row.review_policy)
            .ok_or_else(|| "canonical dispatch review policy fact disappeared".to_string()),
        DispatchReviewPolicySource::TicketKind => ticket
            .map(|row| row.review_policy)
            .ok_or_else(|| "Ticket review policy fact disappeared".to_string()),
        DispatchReviewPolicySource::TaskKind => task
            .map(|row| row.review_policy)
            .ok_or_else(|| "Task review policy fact disappeared".to_string()),
        DispatchReviewPolicySource::Exempt => Ok(DispatchReviewPolicy::Exempt),
    }
}

// ---------------------------------------------------------------------------
// 2. Engineering Child Classification & Review Gate Scope Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineeringChildFacts {
    pub is_archived_or_unrelated: bool,
    pub is_write_scoped_worker: bool,
    pub skips_gate_by_kind: bool,
    pub requires_gate_by_kind: bool,
    pub is_non_subagent_with_file_changes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineeringChildRule {
    pub is_archived_or_unrelated: Option<bool>,
    pub is_write_scoped_worker: Option<bool>,
    pub skips_gate_by_kind: Option<bool>,
    pub requires_gate_by_kind: Option<bool>,
    pub is_non_subagent_with_file_changes: Option<bool>,
    pub is_engineering_child: bool,
}

// @table:decisions object=EngineeringChildGate module=review_op
// Rows use explicit precedence: unrelated child, write-scoped Worker, dispatch kind, file-changing executor, then exemption.
pub const ENGINEERING_CHILD_CLASSIFICATION_TABLE: &[EngineeringChildRule] = &[
    EngineeringChildRule {
        is_archived_or_unrelated: Some(true),
        is_write_scoped_worker: None,
        skips_gate_by_kind: None,
        requires_gate_by_kind: None,
        is_non_subagent_with_file_changes: None,
        is_engineering_child: false,
    },
    EngineeringChildRule {
        is_archived_or_unrelated: Some(false),
        is_write_scoped_worker: Some(true),
        skips_gate_by_kind: None,
        requires_gate_by_kind: None,
        is_non_subagent_with_file_changes: None,
        is_engineering_child: true,
    },
    EngineeringChildRule {
        is_archived_or_unrelated: Some(false),
        is_write_scoped_worker: Some(false),
        skips_gate_by_kind: Some(true),
        requires_gate_by_kind: None,
        is_non_subagent_with_file_changes: None,
        is_engineering_child: false,
    },
    EngineeringChildRule {
        is_archived_or_unrelated: Some(false),
        is_write_scoped_worker: Some(false),
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(true),
        is_non_subagent_with_file_changes: None,
        is_engineering_child: true,
    },
    EngineeringChildRule {
        is_archived_or_unrelated: Some(false),
        is_write_scoped_worker: Some(false),
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(false),
        is_non_subagent_with_file_changes: Some(true),
        is_engineering_child: true,
    },
    EngineeringChildRule {
        is_archived_or_unrelated: None,
        is_write_scoped_worker: None,
        skips_gate_by_kind: None,
        requires_gate_by_kind: None,
        is_non_subagent_with_file_changes: None,
        is_engineering_child: false,
    },
];

pub fn classify_non_exempt_engineering_child(
    child: &TaskSnapshot,
    parent_tid: &str,
    child_has_file_changes: bool,
) -> Result<bool, String> {
    let facts = EngineeringChildFacts {
        is_archived_or_unrelated: child.archived
            || child.parent_task_id.as_deref() != Some(parent_tid),
        is_write_scoped_worker: child.subagent_role == Some(SubagentRole::Worker)
            && !child.write_scope.is_empty(),
        skips_gate_by_kind: child
            .task_kind
            .map(|k| k.skips_plan_and_review_gate())
            .unwrap_or(false),
        requires_gate_by_kind: child
            .task_kind
            .map(|k| k.requires_plan_and_review())
            .unwrap_or(false),
        is_non_subagent_with_file_changes: child.subagent_role.is_none() && child_has_file_changes,
    };
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    ordered(ENGINEERING_CHILD_CLASSIFICATION_TABLE, |r| {
        m(r.is_archived_or_unrelated, facts.is_archived_or_unrelated)
            && m(r.is_write_scoped_worker, facts.is_write_scoped_worker)
            && m(r.skips_gate_by_kind, facts.skips_gate_by_kind)
            && m(r.requires_gate_by_kind, facts.requires_gate_by_kind)
            && m(
                r.is_non_subagent_with_file_changes,
                facts.is_non_subagent_with_file_changes,
            )
    })
    .map(|r| r.is_engineering_child)
    .ok_or_else(|| {
        "ENGINEERING_CHILD_CLASSIFICATION_TABLE decision rejected: no matching row".to_string()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewReceiptGateScope {
    Exempt,
    EnforceReceiptCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewReceiptGateScopeFacts {
    pub requires_plan_and_review: bool,
    pub is_leaf_subagent: bool,
    pub parent_is_implicit_orchestrator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewReceiptGateScopeRule {
    pub id: &'static str,
    pub requires_plan_and_review: Option<bool>,
    pub is_leaf_subagent: Option<bool>,
    pub parent_is_implicit_orchestrator: Option<bool>,
    pub scope: ReviewReceiptGateScope,
}

// @table:decisions object=ReviewReceiptGateScope module=review_op
pub const REVIEW_RECEIPT_GATE_SCOPE_TABLE: &[ReviewReceiptGateScopeRule] = &[
    ReviewReceiptGateScopeRule {
        id: "exempt_non_review_kind",
        requires_plan_and_review: Some(false),
        is_leaf_subagent: None,
        parent_is_implicit_orchestrator: None,
        scope: ReviewReceiptGateScope::Exempt,
    },
    ReviewReceiptGateScopeRule {
        id: "exempt_leaf_subagent",
        requires_plan_and_review: Some(true),
        is_leaf_subagent: Some(true),
        parent_is_implicit_orchestrator: None,
        scope: ReviewReceiptGateScope::Exempt,
    },
    ReviewReceiptGateScopeRule {
        id: "exempt_under_implicit_parent",
        requires_plan_and_review: Some(true),
        is_leaf_subagent: Some(false),
        parent_is_implicit_orchestrator: Some(true),
        scope: ReviewReceiptGateScope::Exempt,
    },
    ReviewReceiptGateScopeRule {
        id: "enforce_top_or_direct_delivery",
        requires_plan_and_review: Some(true),
        is_leaf_subagent: Some(false),
        parent_is_implicit_orchestrator: Some(false),
        scope: ReviewReceiptGateScope::EnforceReceiptCheck,
    },
];

pub fn evaluate_review_receipt_gate_scope(
    facts: ReviewReceiptGateScopeFacts,
) -> Result<ReviewReceiptGateScope, String> {
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    ordered(REVIEW_RECEIPT_GATE_SCOPE_TABLE, |r| {
            m(r.requires_plan_and_review, facts.requires_plan_and_review)
                && m(r.is_leaf_subagent, facts.is_leaf_subagent)
                && m(
                    r.parent_is_implicit_orchestrator,
                    facts.parent_is_implicit_orchestrator,
                )
        })
    .map(|r| r.scope)
    .ok_or_else(|| {
        "REVIEW_RECEIPT_GATE_SCOPE_TABLE decision rejected: no unique matching row".to_string()
    })
}

// ---------------------------------------------------------------------------
// 3. Single Zero-IO Pure Engineering Delivery Acceptance Operator (Contract 3)
// ---------------------------------------------------------------------------

/// Pre-collected report file probe result so `adjudicate_engineering_delivery_acceptance`
/// remains 100% deterministic and zero-IO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReviewReportFileFact {
    Valid { path: String, bytes: usize },
    MissingPath,
    NotMarkdown { path: String },
    PathMismatch { path: String, receipt_path: String },
    FileMissing { path: String },
    TooShort { path: String, bytes: usize },
    ReadError { path: String, error: String },
}

impl ReviewReportFileFact {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }

    pub fn describe_failure(&self) -> String {
        match self {
            Self::Valid { .. } => String::new(),
            Self::MissingPath => {
                "独立 Review 必须提供独立 .md 审查报告路径（reportPath），严禁仅用内联文本代替审查报告。"
                    .to_string()
            }
            Self::NotMarkdown { path } => format!(
                "审查报告必须是独立 .md 文件（收到 `{path}`），严禁内联正文或非 Markdown 路径。"
            ),
            Self::PathMismatch { path, receipt_path } => format!(
                "发送端验证的审查报告路径与 ReviewReceipt 不一致：proof=`{path}`，receipt=`{receipt_path}`。"
            ),
            Self::FileMissing { path } => format!(
                "审查报告文件不存在：`{path}`。请先调用 review.write_report 落盘独立 .md 审查报告。"
            ),
            Self::TooShort { path, bytes } => format!(
                "审查报告内容过短（{bytes} < {MIN_REVIEW_REPORT_BYTES} 字节）：`{path}`，请写入包含核查文件、实测证据与结论的完整 .md 报告。"
            ),
            Self::ReadError { path, error } => format!("无法读取审查报告 `{path}`：{error}"),
        }
    }
}

/// Thin runtime fact-collector that probes a report path on disk ONCE before invoking
/// the zero-IO pure operator `adjudicate_engineering_delivery_acceptance`.
pub fn probe_review_report_file(report_path: Option<&str>) -> ReviewReportFileFact {
    let Some(clean) = report_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return ReviewReportFileFact::MissingPath;
    };
    if !clean.to_ascii_lowercase().ends_with(".md") {
        return ReviewReportFileFact::NotMarkdown {
            path: clean.to_string(),
        };
    }
    let p = Path::new(clean);
    if !p.is_file() {
        return ReviewReportFileFact::FileMissing {
            path: clean.to_string(),
        };
    }
    match std::fs::read_to_string(p) {
        Ok(body) => {
            let trimmed_len = body.trim().len();
            if trimmed_len < MIN_REVIEW_REPORT_BYTES {
                ReviewReportFileFact::TooShort {
                    path: clean.to_string(),
                    bytes: trimmed_len,
                }
            } else {
                ReviewReportFileFact::Valid {
                    path: clean.to_string(),
                    bytes: trimmed_len,
                }
            }
        }
        Err(e) => ReviewReportFileFact::ReadError {
            path: clean.to_string(),
            error: e.to_string(),
        },
    }
}

/// Pure validator wrapper preserving backward-compatible `Result<String, String>` signature
/// for `review.write_report` / `turn.end` report creation checks.
pub fn validate_review_report_file(path: &str) -> Result<String, String> {
    match probe_review_report_file(Some(path)) {
        ReviewReportFileFact::Valid { path, .. } => Ok(path),
        other => Err(other.describe_failure()),
    }
}

/// Pre-collected zero-IO view of a `ReviewReceipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptVerificationFact {
    pub receipt: ReviewReceipt,
    pub report_fact: ReviewReportFileFact,
}

/// Consumer surface invoking the single engineering delivery acceptance operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceConsumer {
    TaskCloseSucceeded,
    TicketResolve,
    SystemReconcile,
    AvailableOperations,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineeringDeliveryAcceptanceFacts<'a> {
    pub consumer: AcceptanceConsumer,
    pub subject_label: &'a str,
    /// Authoritative target engineering task ID being accepted (if task-backed).
    pub target_task_id: Option<&'a str>,
    /// True when dispatch classification / file changes require engineering delivery verification.
    pub requires_engineering_review: bool,
    /// Review policy from Direction A's `SWARM_DISPATCH_ADMISSION_TABLE`.
    pub dispatch_review_policy: DispatchReviewPolicy,
    /// Structured delivery outcome supplied by the caller or recorded on the task.
    pub delivery_outcome: DeliveryOutcome,
    /// True when the task or its engineering children modified files / hold non-empty `write_scope`.
    pub has_code_or_file_changes: bool,
    /// True when live child tasks or active outgoing tickets remain unsettled.
    pub has_live_children_or_delegations: bool,
    /// Current `delivery_version` of the target engineering task (`0` if untouched).
    pub current_delivery_version: u64,
    /// Count of rejected `ReviewReceipt` rounds accumulated on the target task/ticket.
    pub rejected_rounds: usize,
    /// Latest pre-probed `ReviewReceipt` (zero IO inside the operator).
    pub latest_receipt: Option<ReceiptVerificationFact>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineeringAcceptanceFailureKind {
    MissingReviewGateFacts,
    DecisionTableMismatch,
    LiveChildrenInFlight,
    NonDeliveryOutcomeCannotResolve,
    MissingReceipt,
    SelfSignedReceipt,
    MismatchedReviewedTask,
    CircuitBreakerTripped,
    LatestVerdictRejected,
    StaleDeliveryVersion,
    InvalidReportFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineeringDeliveryAcceptanceVerdict {
    Allow {
        verified_receipt: Option<ReviewReceipt>,
    },
    Deny {
        kind: EngineeringAcceptanceFailureKind,
        reason: String,
    },
}

impl EngineeringDeliveryAcceptanceVerdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    pub fn into_result(self) -> Result<Option<ReviewReceipt>, String> {
        match self {
            Self::Allow { verified_receipt } => Ok(verified_receipt),
            Self::Deny { reason, .. } => Err(reason),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AcceptanceDecisionRow {
    has_live_children: Option<bool>,
    outcome_resolves_delivery: Option<bool>,
    allow_non_delivery_task_close: Option<bool>,
    requires_review_now: Option<bool>,
    has_receipt: Option<bool>,
    is_self_signed: Option<bool>,
    target_matches: Option<bool>,
    verdict_is_ok: Option<bool>,
    breaker_tripped: Option<bool>,
    version_fresh: Option<bool>,
    report_valid: Option<bool>,
    failure: Option<EngineeringAcceptanceFailureKind>,
}

// @table:decisions object=EngineeringDeliveryAcceptance module=review_op
// Explicit priority: unsettled children, non-delivery refusal, exempt delivery, allowed read-only close, then receipt checks.
const ENGINEERING_DELIVERY_ACCEPTANCE_TABLE: &[AcceptanceDecisionRow] = &[
    // 1. Live children / active delegations always block formal succeeded settlement.
    AcceptanceDecisionRow {
        has_live_children: Some(true),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::LiveChildrenInFlight),
    },
    // 2. Non-delivery structured outcomes (`InvestigatedOnly`, `PlanProposed`, `ExecutedPendingReview`,
    //    `HandedOff`, `Rejected`) can NEVER resolve a Ticket or auto-reconcile as Resolved, and can
    //    only close a Task when `RequiredOnEngineeringDelivery` had zero code changes.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(false),
        requires_review_now: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve),
    },
    // Read-only process closure does not settle a business delivery.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(true),
        requires_review_now: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: None,
    },
    // 3. Exempt completed delivery passes and permitted read-only process closure pass.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        requires_review_now: Some(false),
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: None,
    },
    // 4. A pure read-only task may close with a non-delivery outcome when policy permits it.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(true),
        requires_review_now: Some(false),
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: None,
    },
    // 5. Engineering review required, but zero receipt exists.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(false),
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::MissingReceipt),
    },
    // 6. Executor self-sign forbidden (`reviewer_task_id == target_task_id`).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(true),
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::SelfSignedReceipt),
    },
    // 7. Receipt belongs to a different reviewed task.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(false),
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::MismatchedReviewedTask),
    },
    // 8. Latest receipt rejected AND 2-round circuit breaker tripped.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(false),
        breaker_tripped: Some(true),
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::CircuitBreakerTripped),
    },
    // 9. Latest receipt rejected (< 2 rounds, rework required).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(false),
        breaker_tripped: Some(false),
        version_fresh: None,
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::LatestVerdictRejected),
    },
    // 10. Verdict is "ok", but subsequent file changes incremented `delivery_version` past `reviewed_delivery_version`.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        version_fresh: Some(false),
        report_valid: None,
        failure: Some(EngineeringAcceptanceFailureKind::StaleDeliveryVersion),
    },
    // 11. Verdict is "ok" and version is fresh, but standalone `.md` report file is missing/invalid.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        version_fresh: Some(true),
        report_valid: Some(false),
        failure: Some(EngineeringAcceptanceFailureKind::InvalidReportFile),
    },
    // 12. All checks passed -> verified engineering delivery!
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        requires_review_now: Some(true),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        version_fresh: Some(true),
        report_valid: Some(true),
        failure: None,
    },
];

/// **Single Authoritative Zero-IO Pure Engineering Delivery Acceptance Operator** (Contract 3).
///
/// Consumed uniformly by all 4 acceptance surfaces:
/// 1. `task.close(outcome="succeeded")`
/// 2. `ticket.resolve`
/// 3. `system:reconcile`
/// 4. `availableOperations` (`TaskOp::Close` & `TicketOp::Resolve`)
pub fn adjudicate_engineering_delivery_acceptance(
    facts: &EngineeringDeliveryAcceptanceFacts<'_>,
) -> EngineeringDeliveryAcceptanceVerdict {
    let outcome_resolves_delivery = facts.delivery_outcome.resolves_business_archive();
    let requires_review_now = facts.requires_engineering_review;
    // Only `TaskCloseSucceeded` on a pure read-only investigation/plan task (`RequiredOnEngineeringDelivery`
    // or `Exempt`, with ZERO file changes) may close a process Task with `InvestigatedOnly` / `PlanProposed`
    // (while leaving the business Bug/Feature and Ticket unresolved). `TicketResolve` and `SystemReconcile`
    // NEVER resolve a ticket on a non-delivery outcome.
    let allow_non_delivery_task_close = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded | AcceptanceConsumer::AvailableOperations
    ) && matches!(
        facts.delivery_outcome,
        DeliveryOutcome::InvestigatedOnly
            | DeliveryOutcome::PlanProposed
            | DeliveryOutcome::HandedOff
    ) && !facts.has_code_or_file_changes
        && facts.dispatch_review_policy != DispatchReviewPolicy::RequiredAlways;

    let has_receipt = facts.latest_receipt.is_some();
    let (is_self_signed, target_matches, verdict_is_ok, version_fresh, report_valid) =
        if let Some(ref rf) = facts.latest_receipt {
            let rec = &rf.receipt;
            let self_signed = facts
                .target_task_id
                .is_some_and(|tid| rec.reviewer_task_id == tid);
            let tgt_ok = facts.target_task_id.is_some_and(|tid| {
                !tid.trim().is_empty() && rec.reviewed_task_id.as_deref() == Some(tid)
            });
            let v_ok = rec.verdict == "ok";
            let fresh = rec.reviewed_delivery_version == Some(facts.current_delivery_version);
            (self_signed, tgt_ok, v_ok, fresh, rf.report_fact.is_valid())
        } else {
            (false, true, false, false, false)
        };
    let breaker_tripped = facts.rejected_rounds >= MAX_REVIEW_REJECT_ROUNDS;

    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let matched = match ordered(ENGINEERING_DELIVERY_ACCEPTANCE_TABLE, |r| {
            m(r.has_live_children, facts.has_live_children_or_delegations)
                && m(r.outcome_resolves_delivery, outcome_resolves_delivery)
                && m(
                    r.allow_non_delivery_task_close,
                    allow_non_delivery_task_close,
                )
                && m(r.requires_review_now, requires_review_now)
                && m(r.has_receipt, has_receipt)
                && m(r.is_self_signed, is_self_signed)
                && m(r.target_matches, target_matches)
                && m(r.verdict_is_ok, verdict_is_ok)
                && m(r.breaker_tripped, breaker_tripped)
                && m(r.version_fresh, version_fresh)
                && m(r.report_valid, report_valid)
        }) {
        Some(row) => row,
        None => {
            return EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: "[ERP 决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE has no matching row; settlement was refused.".to_string(),
            };
        }
    };
    let failure = matched.failure;

    let Some(kind) = failure else {
        return EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: facts.latest_receipt.as_ref().map(|rf| rf.receipt.clone()),
        };
    };

    let reason = format_acceptance_denial_message(kind, facts);
    EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason }
}

/// Validates the evidence carried by a completed cross-machine engineering return.
/// The sender supplies the current task version and a report-file fact collected from disk;
/// both are independent of the ReviewReceipt that is checked by the shared acceptance table.
pub fn adjudicate_remote_engineering_delivery(
    kind: &str,
    project_id: &str,
    delivery_outcome: Option<DeliveryOutcome>,
    proof: Option<&ha_types::RemoteDeliveryProof>,
    receipt: Option<&ReviewReceipt>,
) -> Result<ReviewReceipt, String> {
    let admission = crate::fsm::classify_ticket_dispatch_kind(kind)?;
    if !admission.requires_review {
        return Err(format!(
            "remote engineering proof is not valid for lightweight Ticket kind `{kind}`"
        ));
    }
    let outcome = delivery_outcome
        .ok_or_else(|| "engineering return is missing its delivery outcome".to_string())?;
    let proof = proof.ok_or_else(|| {
        "engineering return is missing sender-validated delivery proof".to_string()
    })?;
    let receipt =
        receipt.ok_or_else(|| "engineering return is missing ReviewReceipt".to_string())?;
    if receipt.reviewer_agent_key.trim().is_empty()
        || ha_types::project_id_from_agent_key(&receipt.reviewer_agent_key) != project_id
    {
        return Err("remote ReviewReceipt reviewer is outside the delegated project".into());
    }
    let report_fact = if proof.review_report_path.trim().is_empty()
        || !proof
            .review_report_path
            .to_ascii_lowercase()
            .ends_with(".md")
    {
        ReviewReportFileFact::MissingPath
    } else if receipt.report_path.as_deref() != Some(proof.review_report_path.as_str()) {
        ReviewReportFileFact::PathMismatch {
            path: proof.review_report_path.clone(),
            receipt_path: receipt.report_path.clone().unwrap_or_default(),
        }
    } else if proof.review_report_bytes < MIN_REVIEW_REPORT_BYTES {
        ReviewReportFileFact::TooShort {
            path: proof.review_report_path.clone(),
            bytes: proof.review_report_bytes,
        }
    } else {
        ReviewReportFileFact::Valid {
            path: proof.review_report_path.clone(),
            bytes: proof.review_report_bytes,
        }
    };
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TicketResolve,
        subject_label: "跨机器工程 Ticket",
        target_task_id: Some(proof.task_id.as_str()),
        requires_engineering_review: true,
        dispatch_review_policy: admission.admission.review_policy,
        delivery_outcome: outcome,
        has_code_or_file_changes: true,
        has_live_children_or_delegations: false,
        current_delivery_version: proof.delivery_version,
        rejected_rounds: 0,
        latest_receipt: Some(ReceiptVerificationFact {
            receipt: receipt.clone(),
            report_fact,
        }),
    });
    match verdict {
        EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: Some(receipt),
        } => Ok(receipt),
        EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: None,
        } => Err("engineering return acceptance produced no verified ReviewReceipt".into()),
        EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } => Err(reason),
    }
}

fn format_acceptance_denial_message(
    kind: EngineeringAcceptanceFailureKind,
    facts: &EngineeringDeliveryAcceptanceFacts<'_>,
) -> String {
    let subj = facts.subject_label;
    match kind {
        EngineeringAcceptanceFailureKind::MissingReviewGateFacts => format!(
            "[ERP 验收门禁拒绝] `{subj}` 的审查事实不可用；拒绝结算。"
        ),
        EngineeringAcceptanceFailureKind::DecisionTableMismatch => format!(
            "[ERP 决策表拒绝] `{subj}` 的验收规则存在缺失或重叠匹配；拒绝结算。"
        ),
        EngineeringAcceptanceFailureKind::LiveChildrenInFlight => format_agent_error(
            AgentErrorCode::LiveChildrenBlockClose,
            &format!(
                "[ERP 验收门禁拒绝] `{subj}` 仍有在途子任务（含独立 Reviewer / Worker）或未结案跨项目委托尚未收口，禁止提前标记为已完成。"
            ),
        ),
        EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => format_agent_error(
            AgentErrorCode::BugTicketConservationBlocksTurnEnd,
            &format!(
                "[ERP 结构化交付结果拒绝] `{subj}` 当前结构化交付结果为 `{}`（非 `verified_delivered`）。仅调查（investigated_only）、仅规划（plan_proposed）、待审查（executed_pending_review）、仅移交（handed_off）或已驳回（rejected）严禁把工程工单/任务标记为已解决交付。",
                facts.delivery_outcome.as_str()
            ),
        ),
        EngineeringAcceptanceFailureKind::MissingReceipt => format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 验收门禁拒绝] 当前阶段：待验收交付。`{subj}` 属于需要独立审查的工程交付，缺失必填验收证据：`ReviewReceipt(verdict=\"ok\")` 与独立 `.md` 审查报告。\n可选下一步：\n1. 正常交付：由 Implicit 调用 `task.create(subagentRole=\"reviewer\", title=\"...\", directive=\"...\")`（无需创建内部 Review Ticket），由独立 Reviewer 调用 `review.write_report` 写入 `.md` 报告并 `turn.end(outcome=\"succeeded\", verdict=\"ok\", reportPath=\"...\", summary=\"...\")`；\n2. 退回/作废：改用 `ticket.reject(reason=\"...\")` 或 `task.close(outcome=\"stopped\", summary=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）"
            ),
        ),
        EngineeringAcceptanceFailureKind::SelfSignedReceipt => format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 验收门禁拒绝] `{subj}` 的审查回执由执行任务自身签发（禁止自审自签）。必须派发独立的只读 Reviewer Task 执行审查并生成 `.md` 报告。"
            ),
        ),
        EngineeringAcceptanceFailureKind::MismatchedReviewedTask => {
            let rec_tgt = facts
                .latest_receipt
                .as_ref()
                .and_then(|r| r.receipt.reviewed_task_id.as_deref())
                .unwrap_or("unknown");
            format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[ERP 验收门禁拒绝] `{subj}` 挂载的审查回执绑定目标为 `{rec_tgt}`，与当前待验收任务 `{}` 不匹配，拒绝串单冒用审查回执。",
                    facts.target_task_id.unwrap_or(subj)
                ),
            )
        }
        EngineeringAcceptanceFailureKind::CircuitBreakerTripped => {
            let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
            let report_hint = rec
                .report_path
                .as_deref()
                .map(|p| format!("（独立审查报告：`{p}`）"))
                .unwrap_or_default();
            format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[ERP 验收门禁拒绝] 当前阶段：审查已累计打回 {} 轮（已达 {} 轮熔断上限，禁止继续重派 Reviewer / Worker）。最新独立 Review（{} / {}）结论为 `{}`{}，未通过审查严禁标记为已解决。\n可选下一步：\n1. 调用 `turn.end(outcome=\"failed\", summary=\"...\")` 或 `ask.agent(question=\"...\")` 将核心分歧与最小可行方案交回显式 Agent / CEO 裁决；\n2. 若确认工单作废或无法继续，调用 `ticket.reject(reason=\"...\")` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                    facts.rejected_rounds,
                    MAX_REVIEW_REJECT_ROUNDS,
                    rec.receipt_id,
                    rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                    rec.verdict,
                    report_hint
                ),
            )
        }
        EngineeringAcceptanceFailureKind::LatestVerdictRejected => {
            let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
            let report_hint = rec
                .report_path
                .as_deref()
                .map(|p| format!("（独立审查报告：`{p}`）"))
                .unwrap_or_default();
            format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[ERP 验收门禁拒绝] 当前阶段：审查打回待返工。最新独立 Review（{} / {}）结论为 `{}`{}，尚未通过。\n可选下一步：\n1. 按审查报告逐项修复问题并验证后，重新派发 `task.create(subagentRole=\"reviewer\")` 生成新的独立 `.md` 报告并取得 `verdict=\"ok\"`；\n2. 若连续 2 轮未收敛或确认无法继续，使用 `ticket.reject(reason=\"...\")` 或 `turn.end(outcome=\"failed\", ...)` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                    rec.receipt_id,
                    rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                    rec.verdict,
                    report_hint
                ),
            )
        }
        EngineeringAcceptanceFailureKind::StaleDeliveryVersion => {
            let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
            format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[ERP 验收门禁拒绝] `{subj}` 的审查回执 `{}` 已失效：审查时的交付版本为 v{}，但后续又发生了代码/文件修改（当前版本 v{}）。修改后必须重新派发独立 Reviewer Task 对最新交付版本生成 `.md` 审查回执。",
                    rec.receipt_id,
                    rec.reviewed_delivery_version.unwrap_or(0),
                    facts.current_delivery_version
                ),
            )
        }
        EngineeringAcceptanceFailureKind::InvalidReportFile => {
            let rf = facts.latest_receipt.as_ref().expect("receipt present");
            format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[ERP 验收门禁拒绝] 审查回执 `{}` 的独立 `.md` 报告校验失败：{}\n请派发独立 Reviewer 调用 `review.write_report` 生成有效 `.md` 报告并签发回执。\n（详见内置 Skill `internal-collaboration-ticket`）",
                    rf.receipt.receipt_id,
                    rf.report_fact.describe_failure()
                ),
            )
        }
    }
}

/// Compatibility helper wrapping `probe_review_report_file` + `adjudicate_engineering_delivery_acceptance`
/// for callers verifying a single receipt at a known version.
pub fn verify_review_receipt_against_table(
    rec: &ReviewReceipt,
    rejected_rounds: usize,
) -> Result<ReviewReceipt, String> {
    let report_fact = probe_review_report_file(rec.report_path.as_deref());
    let cur_ver = rec.reviewed_delivery_version.unwrap_or(0);
    adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TaskCloseSucceeded,
        subject_label: rec.reviewed_task_id.as_deref().unwrap_or(&rec.receipt_id),
        target_task_id: rec.reviewed_task_id.as_deref(),
        requires_engineering_review: true,
        dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
        delivery_outcome: DeliveryOutcome::VerifiedDelivered,
        has_code_or_file_changes: true,
        has_live_children_or_delegations: false,
        current_delivery_version: cur_ver,
        rejected_rounds,
        latest_receipt: Some(ReceiptVerificationFact {
            receipt: rec.clone(),
            report_fact,
        }),
    })
    .into_result()?
    .ok_or_else(|| "missing verified receipt".to_string())
}

// ---------------------------------------------------------------------------
// 4. Ownership Return Disposition & Verdict Synonym Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnershipReturnDisposition {
    pub target_stage: TaskStage,
    pub handoff_reason: &'static str,
    pub delivery_card_status: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OwnershipReturnRule {
    outcome_is_failed: Option<bool>,
    outcome_is_stopped: Option<bool>,
    is_leaf_subagent: Option<bool>,
    is_reviewer_subagent: Option<bool>,
    disposition: OwnershipReturnDisposition,
}

// @table:decisions object=OwnershipReturnDisposition module=review_op
// Rows use explicit precedence: Reviewer rejection, leaf rejection, orchestrator failure, stop, leaf success, then orchestrator success.
const OWNERSHIP_RETURN_DISPOSITION_TABLE: &[OwnershipReturnRule] = &[
    OwnershipReturnRule {
        outcome_is_failed: Some(true),
        outcome_is_stopped: Some(false),
        is_leaf_subagent: Some(true),
        is_reviewer_subagent: Some(true),
        disposition: OwnershipReturnDisposition {
            target_stage: TaskStage::Closed,
            handoff_reason: "reviewer_rejected_return_to_parent",
            delivery_card_status: "failed",
        },
    },
    OwnershipReturnRule {
        outcome_is_failed: Some(true),
        outcome_is_stopped: Some(false),
        is_leaf_subagent: Some(true),
        is_reviewer_subagent: Some(false),
        disposition: OwnershipReturnDisposition {
            target_stage: TaskStage::Closed,
            handoff_reason: "execution_failed_return_to_creator",
            delivery_card_status: "failed",
        },
    },
    OwnershipReturnRule {
        outcome_is_failed: Some(true),
        outcome_is_stopped: Some(false),
        is_leaf_subagent: Some(false),
        is_reviewer_subagent: None,
        disposition: OwnershipReturnDisposition {
            target_stage: TaskStage::ReadyForReview,
            handoff_reason: "execution_failed_return_to_creator",
            delivery_card_status: "failed",
        },
    },
    OwnershipReturnRule {
        outcome_is_failed: Some(false),
        outcome_is_stopped: Some(true),
        is_leaf_subagent: None,
        is_reviewer_subagent: None,
        disposition: OwnershipReturnDisposition {
            target_stage: TaskStage::Closed,
            handoff_reason: "execution_stopped_return_to_creator",
            delivery_card_status: "stopped",
        },
    },
    OwnershipReturnRule {
        outcome_is_failed: Some(false),
        outcome_is_stopped: Some(false),
        is_leaf_subagent: Some(true),
        is_reviewer_subagent: None,
        disposition: OwnershipReturnDisposition {
            target_stage: TaskStage::Closed,
            handoff_reason: "execution_completed_return_to_creator",
            delivery_card_status: "succeeded",
        },
    },
    OwnershipReturnRule {
        outcome_is_failed: None,
        outcome_is_stopped: None,
        is_leaf_subagent: None,
        is_reviewer_subagent: None,
        disposition: OwnershipReturnDisposition {
            target_stage: TaskStage::ReadyForReview,
            handoff_reason: "execution_completed_return_to_creator",
            delivery_card_status: "succeeded",
        },
    },
];

pub fn evaluate_ownership_return_disposition(
    outcome: &str,
    subagent_role: Option<SubagentRole>,
) -> Result<OwnershipReturnDisposition, String> {
    let outcome_is_failed = outcome == "failed";
    let outcome_is_stopped = outcome == "stopped";
    let is_leaf_subagent = subagent_role.is_some();
    let is_reviewer_subagent = subagent_role == Some(SubagentRole::Reviewer);
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    ordered(&OWNERSHIP_RETURN_DISPOSITION_TABLE, |r| {
        m(r.outcome_is_failed, outcome_is_failed)
            && m(r.outcome_is_stopped, outcome_is_stopped)
            && m(r.is_leaf_subagent, is_leaf_subagent)
            && m(r.is_reviewer_subagent, is_reviewer_subagent)
    })
    .map(|r| r.disposition)
    .ok_or_else(|| {
        "OWNERSHIP_RETURN_DISPOSITION_TABLE decision rejected: no matching row".to_string()
    })
}

const REVIEW_VERDICT_SYNONYM_TABLE: &[(&[&str], &str)] = &[
    (
        &["rejected", "reject", "failed", "fail", "blocked", "block"],
        "rejected",
    ),
    (&["ok", "pass", "passed", "approved", "approve"], "ok"),
];

const REVIEW_RECEIPT_OUTCOME_TABLE: &[(&str, bool)] =
    &[("succeeded", true), ("failed", false), ("stopped", false)];

fn review_receipt_outcome_is_issuable(outcome: &str) -> Result<Option<bool>, String> {
    if matching(REVIEW_RECEIPT_OUTCOME_TABLE, |(candidate, _)| {
        *candidate == outcome
    })
    .take(2)
    .count()
        > 1
    {
        return Err(format!(
            "REVIEW_RECEIPT_OUTCOME_TABLE decision rejected: multiple rows match `{outcome}`"
        ));
    }
    Ok(
        select(REVIEW_RECEIPT_OUTCOME_TABLE, |(candidate, _)| {
            *candidate == outcome
        })
        .map(|(_, issuable)| *issuable),
    )
}

/// Resolves a structured verdict only for outcomes allowed by the receipt issuance table.
pub fn resolve_review_verdict(
    explicit_verdict: Option<&str>,
    outcome: &str,
) -> Result<Option<&'static str>, String> {
    if !review_receipt_outcome_is_issuable(outcome)?.unwrap_or(false) {
        return Ok(None);
    }
    let Some(raw) = explicit_verdict.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let lower = raw.to_ascii_lowercase();
    if matching(REVIEW_VERDICT_SYNONYM_TABLE, |(synonyms, _)| {
        synonyms.contains(&lower.as_str())
    })
    .take(2)
    .count()
        > 1
    {
        return Err(format!(
            "REVIEW_VERDICT_SYNONYM_TABLE decision rejected: multiple rows match `{lower}`"
        ));
    }
    Ok(
        select(REVIEW_VERDICT_SYNONYM_TABLE, |(synonyms, _)| {
            synonyms.contains(&lower.as_str())
        })
        .map(|(_, canonical)| *canonical),
    )
}

/// Pure operator that builds an unforgeable runtime `ReviewReceipt` from a completed reviewer task,
/// binding `reviewed_task_id` and `reviewed_delivery_version` without requiring a `review_ticket_id`.
pub fn build_review_receipt_versioned(
    reviewer_snap: &TaskSnapshot,
    reviewer_holder: &str,
    reviewed_task_id: Option<&str>,
    reviewed_delivery_version: Option<u64>,
    outcome: &str,
    explicit_verdict: Option<&str>,
    summary_note: &str,
    report_path: Option<&str>,
) -> Result<Option<ReviewReceipt>, String> {
    let Some(report_path) = report_path.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let reviewed_task_id = reviewed_task_id
        .or(reviewer_snap.parent_task_id.as_deref())
        .map(str::trim)
        .filter(|task_id| !task_id.is_empty());
    let Some(reviewed_task_id) = reviewed_task_id else {
        return Ok(None);
    };
    let Some(reviewed_delivery_version) = reviewed_delivery_version else {
        return Ok(None);
    };
    let Some(verdict) = resolve_review_verdict(explicit_verdict, outcome)? else {
        return Ok(None);
    };
    Ok(Some(ReviewReceipt {
        receipt_id: format!("rev-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        review_ticket_id: reviewer_snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        reviewer_task_id: reviewer_snap.task_id.clone(),
        reviewed_task_id: Some(reviewed_task_id.to_string()),
        reviewed_delivery_version: Some(reviewed_delivery_version),
        reviewer_agent_key: reviewer_holder.to_string(),
        reviewer_provider: reviewer_snap.provider_id.clone(),
        reviewer_model: reviewer_snap.model_override.clone(),
        verdict: verdict.to_string(),
        summary: summary_note.chars().take(400).collect(),
        report_path: Some(report_path.to_string()),
        issued_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }))
}

pub fn build_review_receipt(
    reviewer_snap: &TaskSnapshot,
    reviewer_holder: &str,
    outcome: &str,
    explicit_verdict: Option<&str>,
    summary_note: &str,
    report_path: Option<&str>,
) -> Result<Option<ReviewReceipt>, String> {
    build_review_receipt_versioned(
        reviewer_snap,
        reviewer_holder,
        reviewer_snap.parent_task_id.as_deref(),
        None,
        outcome,
        explicit_verdict,
        summary_note,
        report_path,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_select_rejects_missing_and_ambiguous_policy_rows() {
        let rows = [("same", 1), ("same", 2)];
        assert_eq!(
            select(&rows, |row| row.0 == "absent"),
            None
        );
        assert_eq!(
            select(&rows, |row| row.0 == "same"),
            None
        );
    }

    #[test]
    fn dispatch_review_policy_source_uses_declared_precedence() {
        let canonical = lookup_admission_by_wire_kind("feature")
            .unwrap()
            .review_policy;
        assert_eq!(
            resolve_dispatch_review_policy(Some("feature"), Some(TaskKind::Simple), Some("simple"))
                .unwrap(),
            canonical
        );

        let ticket = lookup_admission_by_wire_kind("feature")
            .unwrap()
            .review_policy;
        assert_eq!(
            resolve_dispatch_review_policy(None, Some(TaskKind::Simple), Some("feature")).unwrap(),
            ticket
        );
    }

    #[test]
    fn typed_verdict_takes_precedence_over_prose_and_outcome() {
        assert_eq!(
            resolve_review_verdict(Some("rejected"), "succeeded").unwrap(),
            Some("rejected")
        );
        assert_eq!(
            resolve_review_verdict(Some("ok"), "succeeded").unwrap(),
            Some("ok")
        );
        assert_eq!(resolve_review_verdict(Some(""), "succeeded").unwrap(), None);
        assert_eq!(
            resolve_review_verdict(Some("unclear"), "succeeded").unwrap(),
            None
        );
        assert_eq!(resolve_review_verdict(None, "succeeded").unwrap(), None);
        assert_eq!(
            resolve_review_verdict(Some("rejected"), "failed").unwrap(),
            None
        );
        assert_eq!(resolve_review_verdict(None, "failed").unwrap(), None);
    }

    #[test]
    fn zero_io_engineering_delivery_acceptance_enforces_ticketless_receipt_version_and_outcomes() {
        let valid_report = ReviewReportFileFact::Valid {
            path: "/tmp/rev-ok.md".into(),
            bytes: 120,
        };
        let mk_rec =
            |reviewer_tid: &str, reviewed_tid: Option<&str>, ver: Option<u64>, verdict: &str| {
                ReviewReceipt {
                    receipt_id: "rev-0001".into(),
                    review_ticket_id: None, // Ticketless intra-project review!
                    reviewer_task_id: reviewer_tid.into(),
                    reviewed_task_id: reviewed_tid.map(ToString::to_string),
                    reviewed_delivery_version: ver,
                    reviewer_agent_key: "p1:implicit".into(),
                    reviewer_provider: None,
                    reviewer_model: Some("gpt-5".into()),
                    verdict: verdict.into(),
                    summary: "Gate 1 & Gate 2 passed".into(),
                    report_path: Some("/tmp/rev-ok.md".into()),
                    issued_at: "2026-12-12T00:00:00Z".into(),
                }
            };

        // 1) Ticketless independent Reviewer receipt (review_ticket_id == None) with matching version PASSES!
        let ok_verdict =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-eng-1",
                target_task_id: Some("task-eng-1"),
                requires_engineering_review: true,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: DeliveryOutcome::VerifiedDelivered,
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 2,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-rev-1", Some("task-eng-1"), Some(2), "ok"),
                    report_fact: valid_report.clone(),
                }),
            });
        assert!(ok_verdict.is_allowed(), "{ok_verdict:?}");

        // A past, missing or future version cannot attest the current delivery.
        for version in [Some(2), None, Some(4)] {
            let stale_verdict =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TicketResolve,
                    subject_label: "tkt-p1-0001",
                    target_task_id: Some("task-eng-1"),
                    requires_engineering_review: true,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: DeliveryOutcome::VerifiedDelivered,
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 3,
                    rejected_rounds: 0,
                    latest_receipt: Some(ReceiptVerificationFact {
                        receipt: mk_rec("task-rev-1", Some("task-eng-1"), version, "ok"),
                        report_fact: valid_report.clone(),
                    }),
                });
            assert!(matches!(
                stale_verdict,
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::StaleDeliveryVersion,
                    ..
                }
            ));
        }
        // 3) Executor self-sign (`reviewer_task_id == target_task_id`) -> REJECTED!
        let self_signed =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-eng-1",
                target_task_id: Some("task-eng-1"),
                requires_engineering_review: true,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: DeliveryOutcome::VerifiedDelivered,
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-eng-1", Some("task-eng-1"), Some(1), "ok"),
                    report_fact: valid_report.clone(),
                }),
            });
        assert!(matches!(
            self_signed,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::SelfSignedReceipt,
                ..
            }
        ));

        // 4) Non-delivery outcomes (`InvestigatedOnly`, `PlanProposed`, `ExecutedPendingReview`)
        //    NEVER resolve an engineering Ticket or auto-reconcile as Resolved!
        for non_deliv in [
            DeliveryOutcome::InvestigatedOnly,
            DeliveryOutcome::PlanProposed,
            DeliveryOutcome::ExecutedPendingReview,
            DeliveryOutcome::HandedOff,
            DeliveryOutcome::Rejected,
        ] {
            let denied =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TicketResolve,
                    subject_label: "tkt-p1-0001",
                    target_task_id: Some("task-eng-1"),
                    requires_engineering_review: true,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                    delivery_outcome: non_deliv,
                    has_code_or_file_changes: false,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 0,
                    rejected_rounds: 0,
                    latest_receipt: None,
                });
            assert!(matches!(
                &denied,
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                    ..
                }
            ));
            let EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } = &denied else {
                unreachable!("non-delivery outcome must be denied")
            };
            assert!(reason.contains("非 `verified_delivered`"), "{reason}");
        }

        // 5) `system:reconcile` on an unreviewed engineering ticket -> REJECTED (never bypasses review)!
        let reconcile_unreviewed =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::SystemReconcile,
                subject_label: "tkt-p1-0002",
                target_task_id: Some("task-eng-2"),
                requires_engineering_review: true,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: DeliveryOutcome::VerifiedDelivered,
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
            });
        assert!(matches!(
            reconcile_unreviewed,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                ..
            }
        ));
    }

    #[test]
    fn ownership_return_and_gate_scope_tables_cover_leaf_and_orchestrator_cases() {
        let rev_fail =
            evaluate_ownership_return_disposition("failed", Some(SubagentRole::Reviewer)).unwrap();
        assert_eq!(rev_fail.target_stage, TaskStage::Closed);
        assert_eq!(
            rev_fail.handoff_reason,
            "reviewer_rejected_return_to_parent"
        );

        let imp_ok = evaluate_ownership_return_disposition("succeeded", None).unwrap();
        assert_eq!(imp_ok.target_stage, TaskStage::ReadyForReview);
        assert_eq!(
            imp_ok.handoff_reason,
            "execution_completed_return_to_creator"
        );

        let stopped = evaluate_ownership_return_disposition("stopped", None).unwrap();
        assert_eq!(stopped.target_stage, TaskStage::Closed);
        assert_eq!(stopped.delivery_card_status, "stopped");

        assert_eq!(
            evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
                requires_plan_and_review: true,
                is_leaf_subagent: false,
                parent_is_implicit_orchestrator: false,
            }),
            Ok(ReviewReceiptGateScope::EnforceReceiptCheck)
        );
        assert_eq!(
            evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
                requires_plan_and_review: true,
                is_leaf_subagent: false,
                parent_is_implicit_orchestrator: true,
            }),
            Ok(ReviewReceiptGateScope::Exempt)
        );
    }

    #[test]
    fn validate_review_report_requires_existing_non_empty_markdown_file() {
        assert!(validate_review_report_file("").is_err());
        assert!(validate_review_report_file("/tmp/inline-not-md.txt").is_err());
        assert!(validate_review_report_file("/tmp/definitely-missing-report-99999.md").is_err());
        let tmp = std::env::temp_dir().join(format!(
            "ha-rev-report-test-{}.md",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&tmp, "short").unwrap();
        assert!(validate_review_report_file(&tmp.display().to_string()).is_err());
        std::fs::write(
            &tmp,
            "# Review Report\n\n- Verified files and blackbox tests passed cleanly.\n",
        )
        .unwrap();
        assert!(validate_review_report_file(&tmp.display().to_string()).is_ok());
        let _ = std::fs::remove_file(&tmp);
    }
}
