use crate::fsm::{
    format_agent_error, lookup_admission_by_task_kind, lookup_admission_by_wire_kind,
    AgentErrorCode, DispatchReviewPolicy,
};
use appsdk_table_engine::{decide, find_rule, Mode};
pub use ha_types::ReviewTier;
use ha_types::{
    DeliveryOutcome, JournalEntry, ReviewReceipt, SubagentRole, TaskKind, TaskSnapshot, TaskStage,
    MAX_REVIEW_REJECT_ROUNDS,
};
use serde::{Deserialize, Serialize};

/// Minimum byte length of a real standalone Markdown review report file (rejects empty/stub files).
pub const MIN_REVIEW_REPORT_BYTES: usize = 1;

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
        requires_gate_by_kind: None,
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: None,
        has_non_exempt_engineering_child: Some(true),
        requirement: ReviewGateRequirement::RequireStandaloneMdReview,
        reason: "存在实际产生代码或写域变更的非豁免工程子任务，必须校验其独立 .md 审查回执",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(true),
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: Some(true),
        has_non_exempt_engineering_child: Some(false),
        requirement: ReviewGateRequirement::RequireStandaloneMdReview,
        reason: "coding/debug/work 工程任务存在真实写域或文件改动，必须经独立 Reviewer 签发 .md 审查回执",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(false),
        is_explicit_or_ceo_root: Some(false),
        has_own_write_scope_or_file_changes: Some(true),
        has_non_exempt_engineering_child: Some(false),
        requirement: ReviewGateRequirement::RequireStandaloneMdReview,
        reason: "执行层任务存在真实写域或文件改动，必须经独立 Reviewer 签发 .md 审查回执",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: Some(false),
        is_explicit_or_ceo_root: Some(true),
        has_own_write_scope_or_file_changes: Some(true),
        has_non_exempt_engineering_child: Some(false),
        requirement: ReviewGateRequirement::Exempt,
        reason: "显式编排根任务且无非豁免工程子任务，无需独立 .md 审查报告",
    },
    ReviewGatePolicyRule {
        skips_gate_by_kind: Some(false),
        requires_gate_by_kind: None,
        is_explicit_or_ceo_root: None,
        has_own_write_scope_or_file_changes: Some(false),
        has_non_exempt_engineering_child: Some(false),
        requirement: ReviewGateRequirement::Exempt,
        reason: "零写盘且无变更工程子任务的核验/记录/协调任务，免除冗余独立 .md 审查门禁",
    },
];

pub fn evaluate_review_gate_requirement(
    facts: ReviewGateFacts,
) -> Result<ReviewGateRequirement, String> {
    let matches_opt = |rule_val: Option<bool>, actual: bool| rule_val.map_or(true, |v| v == actual);
    appsdk_table_engine::decide(&(REVIEW_GATE_POLICY_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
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
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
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
    let source = appsdk_table_engine::decide(&(DISPATCH_REVIEW_POLICY_SOURCE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        matches_opt(rule.has_canonical_kind, has_canonical_kind)
            && matches_opt(rule.has_ticket_kind, has_ticket_kind)
            && matches_opt(rule.has_task_kind, has_task_kind)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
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
// Rows classify children as engineering only when non-exempt AND carrying real write scope or file changes.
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
        requires_gate_by_kind: None,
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
            && (!child.write_scope.is_empty() || child_has_file_changes),
        skips_gate_by_kind: child
            .task_kind
            .map(|k| k.skips_plan_and_review_gate())
            .unwrap_or(false),
        requires_gate_by_kind: child
            .task_kind
            .map(|k| k.requires_plan_and_review())
            .unwrap_or(false),
        is_non_subagent_with_file_changes: child_has_file_changes,
    };
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    appsdk_table_engine::decide(&(ENGINEERING_CHILD_CLASSIFICATION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        m(r.is_archived_or_unrelated, facts.is_archived_or_unrelated)
            && m(r.is_write_scoped_worker, facts.is_write_scoped_worker)
            && m(r.skips_gate_by_kind, facts.skips_gate_by_kind)
            && m(r.requires_gate_by_kind, facts.requires_gate_by_kind)
            && m(
                r.is_non_subagent_with_file_changes,
                facts.is_non_subagent_with_file_changes,
            )
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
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
    appsdk_table_engine::decide(&(REVIEW_RECEIPT_GATE_SCOPE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
            m(r.requires_plan_and_review, facts.requires_plan_and_review)
                && m(r.is_leaf_subagent, facts.is_leaf_subagent)
                && m(
                    r.parent_is_implicit_orchestrator,
                    facts.parent_is_implicit_orchestrator,
                )
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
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

/// Pre-collected zero-IO view of a `ReviewReceipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptVerificationFact {
    pub receipt: ReviewReceipt,
    pub report_fact: ReviewReportFileFact,
}

/// Consumer surface querying the unified review circuit-breaker table (`MAX_REVIEW_REJECT_ROUNDS = 10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCircuitBreakerSurface {
    TaskCreateSubtask,
    TurnEnd,
    DeliveryAcceptance,
}

/// Canonical latest valid review verdict for the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatestReviewVerdict {
    None,
    Ok,
    Rejected,
}

/// Folded review-round summary shared across `task.create`, `turn.end`, and `delivery_acceptance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewRoundSummary {
    pub latest_valid_verdict: LatestReviewVerdict,
    pub latest_reviewed_delivery_version: Option<u64>,
    pub valid_rejection_count: usize,
}

/// Pre-collected review circuit-breaker facts for a target task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewCircuitBreakerFacts {
    pub surface: ReviewCircuitBreakerSurface,
    pub current_delivery_version: u64,
    pub latest_reviewed_delivery_version: Option<u64>,
    pub latest_valid_verdict: LatestReviewVerdict,
    pub valid_rejection_count: usize,
    pub requires_engineering_review: bool,
    pub subject_to_breaker: bool,
    pub has_valid_escalation_recipient: bool,
}

/// Action plan emitted directly by `REVIEW_CIRCUIT_BREAKER_TABLE` via `appsdk_table_engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCircuitBreakerAction {
    Allow,
    BlockSubtaskAndEscalate,
    BlockSubtaskNoRecipient,
    EscalateTurnEndAsFailed,
    DenyTurnEndNoRecipient,
    DenyDeliveryAcceptance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewCircuitBreakerRule {
    pub surface: Option<ReviewCircuitBreakerSurface>,
    pub requires_engineering_review: Option<bool>,
    pub subject_to_breaker: Option<bool>,
    pub latest_verdict: Option<LatestReviewVerdict>,
    pub rejection_limit_reached: Option<bool>,
    pub has_valid_escalation_recipient: Option<bool>,
    pub action: ReviewCircuitBreakerAction,
}

// @table:decisions object=ReviewCircuitBreaker module=review_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const REVIEW_CIRCUIT_BREAKER_TABLE: &[ReviewCircuitBreakerRule] = &[
    ReviewCircuitBreakerRule {
        surface: None,
        requires_engineering_review: Some(false),
        subject_to_breaker: None,
        latest_verdict: None,
        rejection_limit_reached: None,
        has_valid_escalation_recipient: None,
        action: ReviewCircuitBreakerAction::Allow,
    },
    ReviewCircuitBreakerRule {
        surface: None,
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(false),
        latest_verdict: None,
        rejection_limit_reached: None,
        has_valid_escalation_recipient: None,
        action: ReviewCircuitBreakerAction::Allow,
    },
    ReviewCircuitBreakerRule {
        surface: None,
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::None),
        rejection_limit_reached: None,
        has_valid_escalation_recipient: None,
        action: ReviewCircuitBreakerAction::Allow,
    },
    ReviewCircuitBreakerRule {
        surface: None,
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Ok),
        rejection_limit_reached: None,
        has_valid_escalation_recipient: None,
        action: ReviewCircuitBreakerAction::Allow,
    },
    ReviewCircuitBreakerRule {
        surface: None,
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Rejected),
        rejection_limit_reached: Some(false),
        has_valid_escalation_recipient: None,
        action: ReviewCircuitBreakerAction::Allow,
    },
    ReviewCircuitBreakerRule {
        surface: Some(ReviewCircuitBreakerSurface::TaskCreateSubtask),
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Rejected),
        rejection_limit_reached: Some(true),
        has_valid_escalation_recipient: Some(true),
        action: ReviewCircuitBreakerAction::BlockSubtaskAndEscalate,
    },
    ReviewCircuitBreakerRule {
        surface: Some(ReviewCircuitBreakerSurface::TaskCreateSubtask),
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Rejected),
        rejection_limit_reached: Some(true),
        has_valid_escalation_recipient: Some(false),
        action: ReviewCircuitBreakerAction::BlockSubtaskNoRecipient,
    },
    ReviewCircuitBreakerRule {
        surface: Some(ReviewCircuitBreakerSurface::TurnEnd),
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Rejected),
        rejection_limit_reached: Some(true),
        has_valid_escalation_recipient: Some(true),
        action: ReviewCircuitBreakerAction::EscalateTurnEndAsFailed,
    },
    ReviewCircuitBreakerRule {
        surface: Some(ReviewCircuitBreakerSurface::TurnEnd),
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Rejected),
        rejection_limit_reached: Some(true),
        has_valid_escalation_recipient: Some(false),
        action: ReviewCircuitBreakerAction::DenyTurnEndNoRecipient,
    },
    ReviewCircuitBreakerRule {
        surface: Some(ReviewCircuitBreakerSurface::DeliveryAcceptance),
        requires_engineering_review: Some(true),
        subject_to_breaker: Some(true),
        latest_verdict: Some(LatestReviewVerdict::Rejected),
        rejection_limit_reached: Some(true),
        has_valid_escalation_recipient: None,
        action: ReviewCircuitBreakerAction::DenyDeliveryAcceptance,
    },
];

/// Pure helper that folds persisted `ReviewReceipt` history into the current review round summary.
///
/// - Ignores self-signed receipts (`reviewer_task_id == target_task_id`) and receipts bound to a
///   different `reviewed_task_id`.
/// - Counts consecutive valid rejections since the most recent valid `"ok"` verdict whose
///   `reviewed_delivery_version` is not older than the latest rejected version.
pub fn summarize_valid_review_round(
    receipts: &[ReviewReceipt],
    target_task_id: Option<&str>,
) -> ReviewRoundSummary {
    let target = target_task_id.map(str::trim).filter(|s| !s.is_empty());
    let mut latest_valid_verdict = LatestReviewVerdict::None;
    let mut latest_reviewed_delivery_version: Option<u64> = None;
    let mut valid_rejection_count: usize = 0;
    let mut max_rejected_version: Option<u64> = None;

    for rec in receipts {
        if target.is_some_and(|tid| rec.reviewer_task_id.trim() == tid) {
            continue;
        }
        if let (Some(tid), Some(rec_target)) = (
            target,
            rec.reviewed_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            if rec_target != tid {
                continue;
            }
        }
        if rec.verdict == "ok" {
            let supersedes_rejections = match (rec.reviewed_delivery_version, max_rejected_version)
            {
                (Some(ok_ver), Some(rej_ver)) => ok_ver >= rej_ver,
                _ => true,
            };
            if supersedes_rejections {
                latest_valid_verdict = LatestReviewVerdict::Ok;
                latest_reviewed_delivery_version = rec.reviewed_delivery_version;
                valid_rejection_count = 0;
                max_rejected_version = None;
            }
        } else {
            latest_valid_verdict = LatestReviewVerdict::Rejected;
            latest_reviewed_delivery_version = rec.reviewed_delivery_version;
            valid_rejection_count = valid_rejection_count.saturating_add(1);
            if let Some(v) = rec.reviewed_delivery_version {
                max_rejected_version = Some(max_rejected_version.map_or(v, |cur| cur.max(v)));
            }
        }
    }

    ReviewRoundSummary {
        latest_valid_verdict,
        latest_reviewed_delivery_version,
        valid_rejection_count,
    }
}

/// Pure helper determining whether a task has a concrete valid escalation recipient distinct from
/// its current holder (never fabricating human approval when absent).
pub fn has_valid_review_escalation_recipient(
    snap: &TaskSnapshot,
    holder: &str,
    ticket_issuer: Option<&str>,
    parent_agent: Option<&str>,
) -> bool {
    let holder = holder.trim();
    let is_valid = |cand: Option<&str>| {
        cand.map(str::trim).is_some_and(|c| {
            !c.is_empty()
                && c != holder
                && c != "user"
                && c != "human"
                && c != "auto-dispatch"
                && !c.starts_with("framework-")
        })
    };
    is_valid(parent_agent)
        || is_valid(ticket_issuer)
        || is_valid(snap.creator_id.as_deref())
        || is_valid(snap.manager_id.as_deref())
}

/// Evaluates `REVIEW_CIRCUIT_BREAKER_TABLE` via `appsdk_table_engine::find_rule` (`Mode::Unique`).
/// Table conflicts and missing rows return explicit `Err(...)` with zero fallback.
pub fn evaluate_review_circuit_breaker(
    facts: ReviewCircuitBreakerFacts,
) -> Result<ReviewCircuitBreakerAction, String> {
    let rejection_limit_reached = facts.valid_rejection_count >= MAX_REVIEW_REJECT_ROUNDS;
    let m_bool = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let m_surface = |opt: Option<ReviewCircuitBreakerSurface>,
                     actual: ReviewCircuitBreakerSurface| {
        opt.map_or(true, |v| v == actual)
    };
    let m_verdict =
        |opt: Option<LatestReviewVerdict>, actual: LatestReviewVerdict| opt.map_or(true, |v| v == actual);
    let _ = (facts.current_delivery_version, facts.latest_reviewed_delivery_version);

    let row = find_rule(REVIEW_CIRCUIT_BREAKER_TABLE, |r| {
        m_surface(r.surface, facts.surface)
            && m_bool(r.requires_engineering_review, facts.requires_engineering_review)
            && m_bool(r.subject_to_breaker, facts.subject_to_breaker)
            && m_verdict(r.latest_verdict, facts.latest_valid_verdict)
            && m_bool(r.rejection_limit_reached, rejection_limit_reached)
            && m_bool(
                r.has_valid_escalation_recipient,
                facts.has_valid_escalation_recipient,
            )
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("REVIEW_CIRCUIT_BREAKER_TABLE 规则冲突（{code}），拒绝静默兜底。"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "REVIEW_CIRCUIT_BREAKER_TABLE 无匹配行（TABLE_NO_MATCH），拒绝静默兜底。",
        )
    })?;
    Ok(row.action)
}

/// Formats the canonical agent error message for blocking review circuit-breaker actions.
pub fn format_review_circuit_breaker_error(
    action: ReviewCircuitBreakerAction,
    valid_rejection_count: usize,
) -> String {
    match action {
        ReviewCircuitBreakerAction::BlockSubtaskAndEscalate => format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!(
                "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限）：禁止继续自动重派子任务自旋。请立即调用 turn.end(outcome=\"failed\", summary=\"...\") 或 ask.agent(question=\"...\") 交回上级裁决。",
                MAX_REVIEW_REJECT_ROUNDS
            ),
        ),
        ReviewCircuitBreakerAction::BlockSubtaskNoRecipient => format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!(
                "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限）且当前任务缺少有效上级交回接收方：禁止继续自动重派子任务自旋，亦不得伪造人类审批；请显式处理失败或由具备权限的入口发起人工确认。",
                MAX_REVIEW_REJECT_ROUNDS
            ),
        ),
        ReviewCircuitBreakerAction::DenyTurnEndNoRecipient => format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!(
                "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限），但当前任务缺少有效上级交回接收方，无法通过 turn.end 自动上交；请显式关闭失败或联系有效上级处理。",
                MAX_REVIEW_REJECT_ROUNDS
            ),
        ),
        ReviewCircuitBreakerAction::DenyDeliveryAcceptance => format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限），拒绝通过交付验收。",
                MAX_REVIEW_REJECT_ROUNDS
            ),
        ),
        ReviewCircuitBreakerAction::Allow | ReviewCircuitBreakerAction::EscalateTurnEndAsFailed => {
            String::new()
        }
    }
}

/// Pre-collected acceptance summary of direct engineering child tasks when an orchestrator parent
/// has no own edits and no own review receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegatedChildrenAcceptanceFact {
    NotApplicable,
    AllPassed { verified_receipt: Option<ReviewReceipt> },
    Failed {
        kind: EngineeringAcceptanceFailureKind,
        reason: String,
    },
}

impl Default for DelegatedChildrenAcceptanceFact {
    fn default() -> Self {
        Self::NotApplicable
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelegatedChildrenState {
    NotApplicable,
    AllPassed,
    Failed,
}

impl DelegatedChildrenAcceptanceFact {
    fn state(&self) -> DelegatedChildrenState {
        match self {
            Self::NotApplicable => DelegatedChildrenState::NotApplicable,
            Self::AllPassed { .. } => DelegatedChildrenState::AllPassed,
            Self::Failed { .. } => DelegatedChildrenState::Failed,
        }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewTierFacts {
    pub has_recorded_paths: bool,
    pub touches_high_risk_surface: bool,
    pub is_docs_or_config_only: bool,
    pub changed_file_count_le_3: bool,
    pub has_mechanical_verification: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTierPolicyRule {
    pub touches_high_risk_surface: Option<bool>,
    pub has_recorded_paths: Option<bool>,
    pub is_docs_or_config_only: Option<bool>,
    pub changed_file_count_le_3: Option<bool>,
    pub has_mechanical_verification: Option<bool>,
    pub tier: ReviewTier,
}

// Single authoritative risk-based review tier classifier:
// - High-risk surfaces (chips, rule tables, store, security/auth/permission, cross-machine/OTA, Cargo/build) -> L2MandatoryFull
// - <= 3 non-high-risk docs/minor config OR mechanically verified code files -> L0MechanicalExempt
// - Missing paths, >3 files, or unverified non-doc changes -> L1ConsolidatedRoot
// @table:decisions object=ReviewTierPolicy module=review_op
pub const REVIEW_TIER_POLICY_TABLE: &[ReviewTierPolicyRule] = &[
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(true),
        has_recorded_paths: None,
        is_docs_or_config_only: None,
        changed_file_count_le_3: None,
        has_mechanical_verification: None,
        tier: ReviewTier::L2MandatoryFull,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: Some(true),
        changed_file_count_le_3: Some(true),
        has_mechanical_verification: None,
        tier: ReviewTier::L0MechanicalExempt,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: Some(false),
        changed_file_count_le_3: Some(true),
        has_mechanical_verification: Some(true),
        tier: ReviewTier::L0MechanicalExempt,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(false),
        is_docs_or_config_only: None,
        changed_file_count_le_3: None,
        has_mechanical_verification: None,
        tier: ReviewTier::L1ConsolidatedRoot,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: None,
        changed_file_count_le_3: Some(false),
        has_mechanical_verification: None,
        tier: ReviewTier::L1ConsolidatedRoot,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: Some(false),
        changed_file_count_le_3: Some(true),
        has_mechanical_verification: Some(false),
        tier: ReviewTier::L1ConsolidatedRoot,
    },
];

fn normalize_review_path(path: &str) -> String {
    ha_types::normalize_review_path(path)
}

/// Match mode for a `REVIEW_SURFACE_PATH_PATTERN_TABLE` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewSurfacePathMatchKind {
    PathSubstring,
    ExactFileName,
    FileNameSuffix,
    ExcludedDocsFileName,
    AllowedDocsExtension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewSurfacePathPatternRule {
    pub pattern: &'static str,
    pub match_kind: ReviewSurfacePathMatchKind,
}

// @table:decisions object=ReviewSurfacePathPattern module=review_op
pub const REVIEW_SURFACE_PATH_PATTERN_TABLE: &[ReviewSurfacePathPatternRule] = &[
    ReviewSurfacePathPatternRule { pattern: "crates/ha-operators/src/subjects/", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "crates/ha-store/", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: ".appsdk/", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "scripts/chip-freeze-gate", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "node_proxy", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "cluster/", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "ota", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "security", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "auth", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "permission", match_kind: ReviewSurfacePathMatchKind::PathSubstring },
    ReviewSurfacePathPatternRule { pattern: "build.rs", match_kind: ReviewSurfacePathMatchKind::ExactFileName },
    ReviewSurfacePathPatternRule { pattern: "_table.rs", match_kind: ReviewSurfacePathMatchKind::FileNameSuffix },
    ReviewSurfacePathPatternRule { pattern: "cargo.toml", match_kind: ReviewSurfacePathMatchKind::ExactFileName },
    ReviewSurfacePathPatternRule { pattern: "cargo.lock", match_kind: ReviewSurfacePathMatchKind::ExactFileName },
    ReviewSurfacePathPatternRule { pattern: "cargo.toml", match_kind: ReviewSurfacePathMatchKind::ExcludedDocsFileName },
    ReviewSurfacePathPatternRule { pattern: "package.json", match_kind: ReviewSurfacePathMatchKind::ExcludedDocsFileName },
    ReviewSurfacePathPatternRule { pattern: "package-lock.json", match_kind: ReviewSurfacePathMatchKind::ExcludedDocsFileName },
    ReviewSurfacePathPatternRule { pattern: "md", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "txt", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "rst", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "yaml", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "yml", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "css", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "toml", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
    ReviewSurfacePathPatternRule { pattern: "json", match_kind: ReviewSurfacePathMatchKind::AllowedDocsExtension },
];

/// Returns `true` when `path` touches chips, declarative rule tables, persistence store,
/// security/permission boundaries, cross-machine/OTA protocols, or build/lock manifests.
pub fn path_is_high_risk_review_surface(path: &str) -> bool {
    let norm = normalize_review_path(path).to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    find_rule(REVIEW_SURFACE_PATH_PATTERN_TABLE, |rule| match rule.match_kind {
        ReviewSurfacePathMatchKind::PathSubstring => norm.contains(rule.pattern),
        ReviewSurfacePathMatchKind::ExactFileName => file_name == rule.pattern,
        ReviewSurfacePathMatchKind::FileNameSuffix => file_name.ends_with(rule.pattern),
        ReviewSurfacePathMatchKind::ExcludedDocsFileName
        | ReviewSurfacePathMatchKind::AllowedDocsExtension => false,
    })
    .ok()
    .flatten()
    .is_some()
}

/// Returns `true` when `path` is a non-high-risk documentation or minor configuration file.
pub fn path_is_docs_or_minor_config(path: &str) -> bool {
    if path_is_high_risk_review_surface(path) {
        return false;
    }
    let norm = normalize_review_path(path).to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    if find_rule(REVIEW_SURFACE_PATH_PATTERN_TABLE, |rule| {
        rule.match_kind == ReviewSurfacePathMatchKind::ExcludedDocsFileName
            && file_name == rule.pattern
    })
    .expect("REVIEW_SURFACE_PATH_PATTERN_TABLE must be conflict free")
    .is_some()
    {
        return false;
    }
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    find_rule(REVIEW_SURFACE_PATH_PATTERN_TABLE, |rule| {
        rule.match_kind == ReviewSurfacePathMatchKind::AllowedDocsExtension
            && ext == rule.pattern
    })
    .expect("REVIEW_SURFACE_PATH_PATTERN_TABLE must be conflict free")
    .is_some()
}

pub fn evaluate_review_tier(facts: ReviewTierFacts) -> Result<ReviewTier, String> {
    let m = |expected: Option<bool>, actual: bool| expected.is_none_or(|v| v == actual);
    let row = find_rule(REVIEW_TIER_POLICY_TABLE, |rule| {
        m(rule.touches_high_risk_surface, facts.touches_high_risk_surface)
            && m(rule.has_recorded_paths, facts.has_recorded_paths)
            && m(rule.is_docs_or_config_only, facts.is_docs_or_config_only)
            && m(rule.changed_file_count_le_3, facts.changed_file_count_le_3)
            && m(
                rule.has_mechanical_verification,
                facts.has_mechanical_verification,
            )
    })
    .map_err(|code| format!("REVIEW_TIER_POLICY_TABLE error ({code})"))?
    .ok_or_else(|| "REVIEW_TIER_POLICY_TABLE returned no matching rule".to_string())?;
    Ok(row.tier)
}

pub fn classify_review_tier_from_paths(
    paths: &[String],
    has_mechanical_verification: bool,
) -> Result<ReviewTier, String> {
    let mut unique = std::collections::BTreeSet::new();
    for p in paths {
        let norm = normalize_review_path(p);
        if !norm.is_empty() {
            unique.insert(norm);
        }
    }
    let has_recorded_paths = !unique.is_empty();
    let touches_high_risk_surface = unique.iter().any(|p| path_is_high_risk_review_surface(p));
    let is_docs_or_config_only =
        has_recorded_paths && unique.iter().all(|p| path_is_docs_or_minor_config(p));
    let changed_file_count_le_3 = unique.len() <= ha_config::prompt_kernel_table::REVIEW_TIER_L0_MAX_FILES;
    evaluate_review_tier(ReviewTierFacts {
        has_recorded_paths,
        touches_high_risk_surface,
        is_docs_or_config_only,
        changed_file_count_le_3,
        has_mechanical_verification,
    })
}

/// Collects deduplicated changed file paths from `task` and non-reviewer `children`.
/// Prefers incrementally folded `snap.changed_files` and checkpoint `file_changes`; falls back
/// to `write_scope` only for snapshots that have no recorded `file_changes`.
pub fn collect_task_changed_paths_pure<'a, I>(task: &'a TaskSnapshot, children: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let norm = normalize_review_path(raw);
        if !norm.is_empty() && seen.insert(norm.clone()) {
            out.push(norm);
        }
    };
    for snap in std::iter::once(task).chain(
        children
            .into_iter()
            .filter(|c| c.subagent_role != Some(SubagentRole::Reviewer)),
    ) {
        let mut snap_has_file_changes = false;
        for path in &snap.changed_files {
            let norm = normalize_review_path(path);
            if !norm.is_empty() {
                snap_has_file_changes = true;
                push(&norm);
            }
        }
        for ckpt in snap.checkpoint.iter().chain(snap.checkpoints.iter()) {
            if let Some(compressed) = ckpt.compressed.as_ref() {
                for fc in &compressed.file_changes {
                    let norm = normalize_review_path(&fc.path);
                    if !norm.is_empty() {
                        snap_has_file_changes = true;
                        push(&norm);
                    }
                }
            }
        }
        if !snap_has_file_changes {
            for scope_path in &snap.write_scope {
                push(scope_path);
            }
        }
    }
    out
}

fn command_looks_like_verification(cmd: &str) -> bool {
    ha_types::command_looks_like_verification(cmd)
}

/// Scans chronological journal entries and extracts `(ok, summary)` for the latest verification
/// command executed *after* the most recent file edit. Any subsequent edit clears earlier proof.
pub fn extract_latest_verification_from_events(events: &[JournalEntry]) -> Option<(bool, String)> {
    let mut pending_cmds: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut latest: Option<(bool, String)> = None;

    for ev in events {
        match ev.kind.as_str() {
            "tool.call" => {
                let name = ev.data.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(
                    name,
                    "exec_command" | "run_command" | "shell" | "remote.exec" | "bash"
                ) {
                    let args = ev.data.get("arguments");
                    let raw_cmd = args
                        .and_then(|a| {
                            a.get("cmd")
                                .or_else(|| a.get("command"))
                                .or_else(|| a.get("script"))
                                .and_then(|v| v.as_str())
                        })
                        .or_else(|| {
                            ev.data
                                .get("shellTool")
                                .and_then(|s| s.get("rawCommand").or_else(|| s.get("command")))
                                .and_then(|v| v.as_str())
                        })
                        .unwrap_or("");
                    let purpose = args
                        .and_then(|a| a.get("purpose").and_then(|v| v.as_str()))
                        .unwrap_or("");
                    if command_looks_like_verification(raw_cmd)
                        || command_looks_like_verification(purpose)
                    {
                        if let Some(call_id) = ev.data.get("callId").and_then(|v| v.as_str()) {
                            let label = if !raw_cmd.trim().is_empty() {
                                raw_cmd.trim().to_string()
                            } else {
                                purpose.trim().to_string()
                            };
                            pending_cmds.insert(call_id.to_string(), label);
                        }
                    }
                }
            }
            "tool.result" => {
                let name = ev.data.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let ok = ev.data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                let has_file_changes = ev
                    .data
                    .get("semantic")
                    .and_then(|s| s.get("file_changes").or_else(|| s.get("fileChanges")))
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| !arr.is_empty())
                    || ev.data.get("fileChange").is_some();
                if has_file_changes
                    || (ok
                        && matches!(
                            name,
                            "edit_file" | "write_file" | "file.write" | "file.edit" | "apply_patch"
                        ))
                {
                    latest = None;
                }
                if let Some(call_id) = ev.data.get("callId").and_then(|v| v.as_str()) {
                    if let Some(cmd) = pending_cmds.remove(call_id) {
                        let status = if ok { "通过" } else { "失败" };
                        let preview: String = cmd.chars().take(180).collect();
                        latest = Some((ok, format!("{status}: {preview}")));
                    }
                }
            }
            _ => {}
        }
    }
    latest
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineeringDeliveryAcceptanceFacts<'a> {
    pub consumer: AcceptanceConsumer,
    pub subject_label: &'a str,
    /// Authoritative target engineering task ID being accepted (if task-backed).
    pub target_task_id: Option<&'a str>,
    /// True when dispatch classification / file changes require engineering delivery verification.
    pub requires_engineering_review: bool,
    /// Risk-based review tier evaluated from touched file paths and verification proof.
    pub review_tier: ReviewTier,
    /// Review policy from Direction A's `SWARM_DISPATCH_ADMISSION_TABLE`.
    pub dispatch_review_policy: DispatchReviewPolicy,
    /// Structured delivery outcome supplied by the caller or recorded on the task.
    pub delivery_outcome: Option<DeliveryOutcome>,
    /// True when the task or its engineering children modified files / hold non-empty `write_scope`.
    pub has_code_or_file_changes: bool,
    /// True when live child tasks or active outgoing tickets remain unsettled.
    pub has_live_children_or_delegations: bool,
    /// Current `delivery_version` of the target engineering task (`0` if untouched).
    pub current_delivery_version: u64,
    /// Count of valid consecutive rejected `ReviewReceipt` rounds in the current round.
    pub rejected_rounds: usize,
    /// Latest pre-probed `ReviewReceipt` (zero IO inside the operator).
    pub latest_receipt: Option<ReceiptVerificationFact>,
    /// Pre-collected direct engineering child acceptance summary (for orchestrator parents with no own edits/receipts).
    pub delegated_children: DelegatedChildrenAcceptanceFact,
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
enum AcceptancePlan {
    AllowOwnOrExempt,
    AllowDelegatedChildren,
    DenyDelegatedChildren,
    Deny(EngineeringAcceptanceFailureKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AcceptanceDecisionRow {
    has_live_children: Option<bool>,
    has_delivery_outcome: Option<bool>,
    outcome_resolves_delivery: Option<bool>,
    allow_non_delivery_task_close: Option<bool>,
    allow_exempt_task_close: Option<bool>,
    requires_review_now: Option<bool>,
    delegated_children: Option<DelegatedChildrenState>,
    has_receipt: Option<bool>,
    is_self_signed: Option<bool>,
    target_matches: Option<bool>,
    verdict_is_ok: Option<bool>,
    breaker_tripped: Option<bool>,
    version_fresh: Option<bool>,
    report_valid: Option<bool>,
    plan: AcceptancePlan,
}

// @table:decisions object=EngineeringDeliveryAcceptance module=review_op
// Explicit priority: unsettled children, exempt task close, missing/non-delivery outcome refusal,
// allowed read-only close, exempt delivery, delegated engineering children, then own receipt checks.
const ENGINEERING_DELIVERY_ACCEPTANCE_TABLE: &[AcceptanceDecisionRow] = &[
    // 1. Live children / active delegations always block formal succeeded settlement.
    AcceptanceDecisionRow {
        has_live_children: Some(true),
        has_delivery_outcome: None,
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: None,
        delegated_children: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::LiveChildrenInFlight),
    },
    // 2. Review-exempt task close / availableOperations without live children passes cleanly.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: None,
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: Some(true),
        requires_review_now: Some(false),
        delegated_children: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::AllowOwnOrExempt,
    },
    // 3. Missing structured deliveryOutcome on any non-exempt task/ticket is explicitly rejected.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(false),
        outcome_resolves_delivery: None,
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: None,
        delegated_children: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve),
    },
    // 4. Non-delivery structured outcomes (`InvestigatedOnly`, `PlanProposed`, `ExecutedPendingReview`,
    //    `HandedOff`, `Rejected`) can NEVER resolve a Ticket or auto-reconcile as Resolved, and can
    //    only close a pure read-only Task with zero file changes and no delegated engineering children.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(false),
        allow_exempt_task_close: None,
        requires_review_now: None,
        delegated_children: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve),
    },
    // 5. Permitted pure read-only process closure (zero file changes, no delegated engineering children).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(true),
        allow_exempt_task_close: None,
        requires_review_now: None,
        delegated_children: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::AllowOwnOrExempt,
    },
    // 6. Exempt completed delivery (e.g. search/simple Ticket with `verified_delivered`).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(false),
        delegated_children: None,
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::AllowOwnOrExempt,
    },
    // 7. Orchestrator parent with no own edits/receipts whose direct engineering child failed acceptance.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::Failed),
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::DenyDelegatedChildren,
    },
    // 8. Orchestrator parent with own `verified_delivered` outcome and no own edits/receipts whose
    //    direct engineering children all passed acceptance.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::AllPassed),
        has_receipt: None,
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::AllowDelegatedChildren,
    },
    // 9. Engineering review required, but zero receipt exists.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(false),
        is_self_signed: None,
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::MissingReceipt),
    },
    // 10. Executor self-sign forbidden (`reviewer_task_id == target_task_id`).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(true),
        target_matches: None,
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::SelfSignedReceipt),
    },
    // 11. Receipt belongs to a different reviewed task.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(false),
        verdict_is_ok: None,
        breaker_tripped: None,
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::MismatchedReviewedTask),
    },
    // 12. Latest receipt rejected AND unified review circuit breaker tripped.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(false),
        breaker_tripped: Some(true),
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::CircuitBreakerTripped),
    },
    // 13. Latest receipt rejected (< 2 rounds, rework required).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(false),
        breaker_tripped: Some(false),
        version_fresh: None,
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::LatestVerdictRejected),
    },
    // 14. Verdict is "ok", but subsequent file changes incremented `delivery_version` past `reviewed_delivery_version`.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        version_fresh: Some(false),
        report_valid: None,
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::StaleDeliveryVersion),
    },
    // 15. Verdict is "ok" and version is fresh, but standalone `.md` report file is missing/invalid.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        version_fresh: Some(true),
        report_valid: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::InvalidReportFile),
    },
    // 16. All checks passed -> verified engineering delivery!
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        allow_non_delivery_task_close: None,
        allow_exempt_task_close: None,
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        version_fresh: Some(true),
        report_valid: Some(true),
        plan: AcceptancePlan::AllowOwnOrExempt,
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
    let l0_exempt = facts.review_tier == ReviewTier::L0MechanicalExempt
        && facts.dispatch_review_policy != DispatchReviewPolicy::RequiredAlways;
    let requires_review_now = facts.requires_engineering_review && !l0_exempt;
    let delegated_state = facts.delegated_children.state();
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
            let fresh = if v_ok {
                rec.reviewed_delivery_version.is_some_and(|ver| {
                    ver <= facts.current_delivery_version
                        && (facts.current_delivery_version == 0 || ver > 0)
                })
            } else {
                rec.reviewed_delivery_version == Some(facts.current_delivery_version)
            };
            (self_signed, tgt_ok, v_ok, fresh, rf.report_fact.is_valid())
        } else {
            (false, true, false, false, false)
        };
    let receipt_proves_verified =
        has_receipt && !is_self_signed && target_matches && verdict_is_ok && version_fresh && report_valid;
    let delegated_proves_verified = delegated_state == DelegatedChildrenState::AllPassed;
    let is_interactive_settlement = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded
            | AcceptanceConsumer::TicketResolve
            | AcceptanceConsumer::AvailableOperations
    );
    // Only a verified review receipt (or an all-passed delegated engineering subtree) may promote a
    // settlement to `VerifiedDelivered`. A missing `deliveryOutcome` is NEVER promoted: the caller must
    // declare the structured result, so table row 3 (`has_delivery_outcome=false`) stays reachable.
    let effective_delivery_outcome = if is_interactive_settlement
        && facts.delivery_outcome != Some(DeliveryOutcome::Rejected)
        && requires_review_now
        && (receipt_proves_verified || delegated_proves_verified)
    {
        Some(DeliveryOutcome::VerifiedDelivered)
    } else {
        facts.delivery_outcome
    };

    let has_delivery_outcome = effective_delivery_outcome.is_some();
    let outcome_resolves_delivery =
        effective_delivery_outcome.is_some_and(DeliveryOutcome::resolves_business_archive);
    // "Exempt" must be the declared dispatch review policy, not merely "no review needed right now":
    // a `RequiredOnEngineeringDelivery` task that happens to carry zero file changes still owes an
    // explicit `deliveryOutcome`.
    let allow_exempt_task_close = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded | AcceptanceConsumer::AvailableOperations
    ) && facts.dispatch_review_policy == DispatchReviewPolicy::Exempt;
    // Only `TaskCloseSucceeded` / `AvailableOperations` on a pure read-only investigation/plan task
    // (`RequiredOnEngineeringDelivery` or `Exempt`, with ZERO file changes and no delegated
    // engineering children) may close a process Task with `InvestigatedOnly` / `PlanProposed` / `HandedOff`
    // (while leaving the business Bug/Feature and Ticket unresolved). `TicketResolve` and `SystemReconcile`
    // NEVER resolve a ticket on a non-delivery outcome.
    let allow_non_delivery_task_close = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded | AcceptanceConsumer::AvailableOperations
    ) && matches!(
        effective_delivery_outcome,
        Some(
            DeliveryOutcome::InvestigatedOnly
                | DeliveryOutcome::PlanProposed
                | DeliveryOutcome::HandedOff
        )
    ) && !facts.has_code_or_file_changes
        && delegated_state == DelegatedChildrenState::NotApplicable
        && facts.dispatch_review_policy != DispatchReviewPolicy::RequiredAlways;
    let latest_valid_verdict = match &facts.latest_receipt {
        Some(rf) if !is_self_signed && target_matches => {
            if rf.receipt.verdict == "ok" {
                LatestReviewVerdict::Ok
            } else {
                LatestReviewVerdict::Rejected
            }
        }
        _ => LatestReviewVerdict::None,
    };
    let breaker_tripped = match evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
        surface: ReviewCircuitBreakerSurface::DeliveryAcceptance,
        current_delivery_version: facts.current_delivery_version,
        latest_reviewed_delivery_version: facts
            .latest_receipt
            .as_ref()
            .and_then(|rf| rf.receipt.reviewed_delivery_version),
        latest_valid_verdict,
        valid_rejection_count: facts.rejected_rounds,
        requires_engineering_review: requires_review_now,
        subject_to_breaker: true,
        has_valid_escalation_recipient: false,
    }) {
        Ok(ReviewCircuitBreakerAction::DenyDeliveryAcceptance) => true,
        Ok(_) => false,
        Err(reason) => {
            return EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason,
            };
        }
    };

    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let m_del =
        |opt: Option<DelegatedChildrenState>, actual: DelegatedChildrenState| {
            opt.map_or(true, |v| v == actual)
        };
    let matched = match decide(
        ENGINEERING_DELIVERY_ACCEPTANCE_TABLE,
        Mode::Ordered,
        |r| {
            m(r.has_live_children, facts.has_live_children_or_delegations)
                && m(r.has_delivery_outcome, has_delivery_outcome)
                && m(r.outcome_resolves_delivery, outcome_resolves_delivery)
                && m(
                    r.allow_non_delivery_task_close,
                    allow_non_delivery_task_close,
                )
                && m(r.allow_exempt_task_close, allow_exempt_task_close)
                && m(r.requires_review_now, requires_review_now)
                && m_del(r.delegated_children, delegated_state)
                && m(r.has_receipt, has_receipt)
                && m(r.is_self_signed, is_self_signed)
                && m(r.target_matches, target_matches)
                && m(r.verdict_is_ok, verdict_is_ok)
                && m(r.breaker_tripped, breaker_tripped)
                && m(r.version_fresh, version_fresh)
                && m(r.report_valid, report_valid)
        },
        |r| Ok(r.plan),
    ) {
        Ok(mut plans) => match plans.pop() {
            Some(plan) => plan,
            None => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                    reason: "[决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE returned empty plan; settlement was refused.".to_string(),
                };
            }
        },
        Err(code) => {
            return EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: format!("[决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE 决策失败（{code}）；拒绝结算。"),
            };
        }
    };

    match matched {
        AcceptancePlan::AllowOwnOrExempt => EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: if requires_review_now {
                facts.latest_receipt.as_ref().map(|rf| rf.receipt.clone())
            } else {
                None
            },
        },
        AcceptancePlan::AllowDelegatedChildren => match &facts.delegated_children {
            DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt } => {
                EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt: verified_receipt.clone(),
                }
            }
            _ => EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: "[决策表拒绝] delegated children acceptance fact disappeared.".to_string(),
            },
        },
        AcceptancePlan::DenyDelegatedChildren => match &facts.delegated_children {
            DelegatedChildrenAcceptanceFact::Failed { kind, reason } => {
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: *kind,
                    reason: reason.clone(),
                }
            }
            _ => EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: "[决策表拒绝] delegated children failure fact disappeared.".to_string(),
            },
        },
        AcceptancePlan::Deny(kind) => {
            let reason = format_acceptance_denial_message(kind, facts);
            EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason }
        }
    }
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
        review_tier: ReviewTier::L2MandatoryFull,
        dispatch_review_policy: admission.admission.review_policy,
        delivery_outcome: Some(outcome),
        has_code_or_file_changes: true,
        has_live_children_or_delegations: false,
        current_delivery_version: proof.delivery_version,
        rejected_rounds: 0,
        latest_receipt: Some(ReceiptVerificationFact {
            receipt: receipt.clone(),
            report_fact,
        }),
        delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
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
            "[验收门禁拒绝] `{subj}` 的审查事实不可用；拒绝结算。"
        ),
        EngineeringAcceptanceFailureKind::DecisionTableMismatch => format!(
            "[决策表拒绝] `{subj}` 的验收规则存在缺失或重叠匹配；拒绝结算。"
        ),
        EngineeringAcceptanceFailureKind::LiveChildrenInFlight => format_agent_error(
            AgentErrorCode::LiveChildrenBlockClose,
            &format!(
                "[验收门禁拒绝] `{subj}` 仍有在途子任务（含独立 Reviewer / Worker）或未结案跨项目委托尚未收口，禁止提前标记为已完成。"
            ),
        ),
        EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => format_agent_error(
            AgentErrorCode::BugTicketConservationBlocksTurnEnd,
            &match facts.delivery_outcome {
                Some(outcome) => format!(
                    "[结构化交付结果拒绝] `{subj}` 当前结构化交付结果为 `{}`（非 `verified_delivered`）。仅调查（investigated_only）、仅规划（plan_proposed）、待审查（executed_pending_review）、仅移交（handed_off）或已驳回（rejected）严禁把工程工单/任务标记为已解决交付。",
                    outcome.as_str()
                ),
                None => format!(
                    "[结构化交付结果拒绝] `{subj}` 缺少结构化 deliveryOutcome，不能凭摘要或 ReviewReceipt 验收。"
                ),
            },
        ),
        EngineeringAcceptanceFailureKind::MissingReceipt => format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[验收门禁拒绝] 当前阶段：待验收交付。`{subj}` 属于需要独立审查的工程交付，缺失必填验收证据：`ReviewReceipt(verdict=\"ok\")` 与独立 `.md` 审查报告。\n可选下一步：\n1. 正常交付：由 Implicit 调用 `task.create(subagentRole=\"reviewer\", title=\"...\", directive=\"...\")`（无需创建内部 Review Ticket），由独立 Reviewer 调用 `review.write_report` 写入 `.md` 报告并 `turn.end(outcome=\"succeeded\", verdict=\"ok\", reportPath=\"...\", summary=\"...\")`；\n2. 退回/作废：改用 `ticket.reject(reason=\"...\")` 或 `task.close(outcome=\"stopped\", summary=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）"
            ),
        ),
        EngineeringAcceptanceFailureKind::SelfSignedReceipt => format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[验收门禁拒绝] `{subj}` 的审查回执由执行任务自身签发（禁止自审自签）。必须派发独立的只读 Reviewer Task 执行审查并生成 `.md` 报告。"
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
                    "[验收门禁拒绝] `{subj}` 挂载的审查回执绑定目标为 `{rec_tgt}`，与当前待验收任务 `{}` 不匹配，拒绝串单冒用审查回执。",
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
                    "[验收门禁拒绝] 当前阶段：审查已累计打回 {} 轮（已达 {} 轮熔断上限，禁止继续重派 Reviewer / Worker）。最新独立 Review（{} / {}）结论为 `{}`{}，未通过审查严禁标记为已解决。\n可选下一步：\n1. 调用 `turn.end(outcome=\"failed\", summary=\"...\")` 或 `ask.agent(question=\"...\")` 将核心分歧与最小可行方案交回显式 Agent / CEO 裁决；\n2. 若确认工单作废或无法继续，调用 `ticket.reject(reason=\"...\")` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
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
                    "[验收门禁拒绝] 当前阶段：审查打回待返工。最新独立 Review（{} / {}）结论为 `{}`{}，尚未通过。\n可选下一步：\n1. 按审查报告逐项修复问题并验证后，重新派发 `task.create(subagentRole=\"reviewer\")` 生成新的独立 `.md` 报告并取得 `verdict=\"ok\"`；\n2. 若连续 {} 轮未收敛或确认无法继续，使用 `ticket.reject(reason=\"...\")` 或 `turn.end(outcome=\"failed\", ...)` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                    rec.receipt_id,
                    rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                    rec.verdict,
                    report_hint,
                    MAX_REVIEW_REJECT_ROUNDS
                ),
            )
        }
        EngineeringAcceptanceFailureKind::StaleDeliveryVersion => {
            let rec = &facts.latest_receipt.as_ref().expect("receipt present").receipt;
            format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[验收门禁拒绝] `{subj}` 的审查回执 `{}` 已失效：审查时的交付版本为 v{}，但后续又发生了代码/文件修改（当前版本 v{}）。修改后必须重新派发独立 Reviewer Task 对最新交付版本生成 `.md` 审查回执。",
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
                    "[验收门禁拒绝] 审查回执 `{}` 的独立 `.md` 报告校验失败：{}\n请派发独立 Reviewer 调用 `review.write_report` 生成有效 `.md` 报告并签发回执。\n（详见内置 Skill `internal-collaboration-ticket`）",
                    rf.receipt.receipt_id,
                    rf.report_fact.describe_failure()
                ),
            )
        }
    }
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
    appsdk_table_engine::decide(&(&OWNERSHIP_RETURN_DISPOSITION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        m(r.outcome_is_failed, outcome_is_failed)
            && m(r.outcome_is_stopped, outcome_is_stopped)
            && m(r.is_leaf_subagent, is_leaf_subagent)
            && m(r.is_reviewer_subagent, is_reviewer_subagent)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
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
    appsdk_table_engine::find_rule(REVIEW_RECEIPT_OUTCOME_TABLE, |(candidate, _)| {
        *candidate == outcome
    })
    .map(|row| row.map(|(_, issuable)| *issuable))
    .map_err(str::to_owned)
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
    appsdk_table_engine::find_rule(REVIEW_VERDICT_SYNONYM_TABLE, |(synonyms, _)| {
        synonyms.contains(&lower.as_str())
    })
    .map(|row| row.map(|(_, canonical)| *canonical))
    .map_err(str::to_owned)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_select_rejects_missing_and_ambiguous_policy_rows() {
        let rows = [("same", 1), ("same", 2)];
        assert_eq!(appsdk_table_engine::find_rule(&rows, |row| row.0 == "absent"), Ok(None));
        assert_eq!(
            appsdk_table_engine::find_rule(&rows, |row| row.0 == "same").unwrap_err(),
            "TABLE_RULE_AMBIGUOUS"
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
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 2,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-rev-1", Some("task-eng-1"), Some(2), "ok"),
                    report_fact: valid_report.clone(),
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(ok_verdict.is_allowed(), "{ok_verdict:?}");

        // Closeout-only single review: a verified v2 `ok` receipt stays fresh when final
        // wrap-up bumps `current_delivery_version` to 3, eliminating redundant re-review loops.
        let post_ok_wrapup_verdict =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TicketResolve,
                subject_label: "tkt-p1-0001",
                target_task_id: Some("task-eng-1"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 3,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-rev-1", Some("task-eng-1"), Some(2), "ok"),
                    report_fact: valid_report.clone(),
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(post_ok_wrapup_verdict.is_allowed(), "{post_ok_wrapup_verdict:?}");

        // Zero-version (unreviewed baseline when current > 0), missing, or future versions are rejected.
        for version in [Some(0), None, Some(4)] {
            let stale_verdict =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TicketResolve,
                    subject_label: "tkt-p1-0001",
                    target_task_id: Some("task-eng-1"),
                    requires_engineering_review: true,
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 3,
                    rejected_rounds: 0,
                    latest_receipt: Some(ReceiptVerificationFact {
                        receipt: mk_rec("task-rev-1", Some("task-eng-1"), version, "ok"),
                        report_fact: valid_report.clone(),
                    }),
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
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
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-eng-1", Some("task-eng-1"), Some(1), "ok"),
                    report_fact: valid_report.clone(),
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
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
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                    delivery_outcome: Some(non_deliv),
                    has_code_or_file_changes: false,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 0,
                    rejected_rounds: 0,
                    latest_receipt: None,
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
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
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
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
    fn unified_review_circuit_breaker_covers_all_surfaces_two_rejections_then_pass_and_version_bump() {
        let mk_rec =
            |id: &str, reviewer: &str, reviewed: &str, ver: u64, verdict: &str| ReviewReceipt {
                receipt_id: id.into(),
                review_ticket_id: None,
                reviewer_task_id: reviewer.into(),
                reviewed_task_id: Some(reviewed.into()),
                reviewed_delivery_version: Some(ver),
                reviewer_agent_key: "p1:implicit".into(),
                reviewer_provider: None,
                reviewer_model: Some("gpt-5".into()),
                verdict: verdict.into(),
                summary: verdict.into(),
                report_path: Some("/tmp/rev.md".into()),
                issued_at: "2026-12-13T00:00:00Z".into(),
            };

        // Exhaustive Cartesian check proves REVIEW_CIRCUIT_BREAKER_TABLE has unique match for every input.
        for surface in [
            ReviewCircuitBreakerSurface::TaskCreateSubtask,
            ReviewCircuitBreakerSurface::TurnEnd,
            ReviewCircuitBreakerSurface::DeliveryAcceptance,
        ] {
            for requires_engineering_review in [false, true] {
                for subject_to_breaker in [false, true] {
                    for latest_valid_verdict in [
                        LatestReviewVerdict::None,
                        LatestReviewVerdict::Ok,
                        LatestReviewVerdict::Rejected,
                    ] {
                        for valid_rejection_count in [
                            0usize,
                            1,
                            2,
                            MAX_REVIEW_REJECT_ROUNDS - 1,
                            MAX_REVIEW_REJECT_ROUNDS,
                            MAX_REVIEW_REJECT_ROUNDS + 1,
                        ] {
                            for has_valid_escalation_recipient in [false, true] {
                                let res = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                                    surface,
                                    current_delivery_version: 2,
                                    latest_reviewed_delivery_version: Some(2),
                                    latest_valid_verdict,
                                    valid_rejection_count,
                                    requires_engineering_review,
                                    subject_to_breaker,
                                    has_valid_escalation_recipient,
                                });
                                assert!(res.is_ok(), "unique match required: {res:?}");
                            }
                        }
                    }
                }
            }
        }

        // 1) Two consecutive valid rejections (and up to MAX_REVIEW_REJECT_ROUNDS - 1 = 9)
        //    must still ALLOW rework/review across all 3 surfaces; only MAX_REVIEW_REJECT_ROUNDS (10)
        //    trips all 3 surfaces consistently (no create->end->create loop).
        let two_rejs = vec![
            mk_rec("r1", "rev-1", "task-1", 1, "rejected"),
            mk_rec("r2", "rev-2", "task-1", 2, "rejected"),
        ];
        let sum2 = summarize_valid_review_round(&two_rejs, Some("task-1"));
        assert_eq!(sum2.latest_valid_verdict, LatestReviewVerdict::Rejected);
        assert_eq!(sum2.valid_rejection_count, 2);
        for surface in [
            ReviewCircuitBreakerSurface::TaskCreateSubtask,
            ReviewCircuitBreakerSurface::TurnEnd,
            ReviewCircuitBreakerSurface::DeliveryAcceptance,
        ] {
            assert_eq!(
                evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface,
                    current_delivery_version: 2,
                    latest_reviewed_delivery_version: sum2.latest_reviewed_delivery_version,
                    latest_valid_verdict: sum2.latest_valid_verdict,
                    valid_rejection_count: sum2.valid_rejection_count,
                    requires_engineering_review: true,
                    subject_to_breaker: true,
                    has_valid_escalation_recipient: true,
                })
                .unwrap(),
                ReviewCircuitBreakerAction::Allow,
                "2 rejections must remain Allow under 10-round breaker on {surface:?}"
            );
            assert_eq!(
                evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface,
                    current_delivery_version: 9,
                    latest_reviewed_delivery_version: Some(9),
                    latest_valid_verdict: LatestReviewVerdict::Rejected,
                    valid_rejection_count: MAX_REVIEW_REJECT_ROUNDS - 1,
                    requires_engineering_review: true,
                    subject_to_breaker: true,
                    has_valid_escalation_recipient: true,
                })
                .unwrap(),
                ReviewCircuitBreakerAction::Allow,
                "9 rejections must remain Allow under 10-round breaker on {surface:?}"
            );
        }

        let max_rejs: Vec<ReviewReceipt> = (1..=MAX_REVIEW_REJECT_ROUNDS)
            .map(|i| mk_rec(&format!("r{i}"), &format!("rev-{i}"), "task-1", i as u64, "rejected"))
            .collect();
        let sum_max = summarize_valid_review_round(&max_rejs, Some("task-1"));
        assert_eq!(sum_max.latest_valid_verdict, LatestReviewVerdict::Rejected);
        assert_eq!(sum_max.valid_rejection_count, MAX_REVIEW_REJECT_ROUNDS);
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::TaskCreateSubtask,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: true,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::BlockSubtaskAndEscalate
        );
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::TurnEnd,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: true,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::EscalateTurnEndAsFailed
        );
        // Without a valid escalation recipient, TurnEnd fails explicitly (never fakes human approval).
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::TurnEnd,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: false,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::DenyTurnEndNoRecipient
        );
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::DeliveryAcceptance,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: false,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::DenyDeliveryAcceptance
        );

        // 2) MAX_REVIEW_REJECT_ROUNDS rejections followed by a human-coordinated PASS MUST NOT stay tripped!
        let mut rejs_then_pass = max_rejs.clone();
        rejs_then_pass.push(mk_rec(
            "r-pass",
            "rev-pass",
            "task-1",
            MAX_REVIEW_REJECT_ROUNDS as u64,
            "ok",
        ));
        let sum_pass = summarize_valid_review_round(&rejs_then_pass, Some("task-1"));
        assert_eq!(sum_pass.latest_valid_verdict, LatestReviewVerdict::Ok);
        assert_eq!(sum_pass.valid_rejection_count, 0);
        for surface in [
            ReviewCircuitBreakerSurface::TaskCreateSubtask,
            ReviewCircuitBreakerSurface::TurnEnd,
            ReviewCircuitBreakerSurface::DeliveryAcceptance,
        ] {
            assert_eq!(
                evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface,
                    current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                    latest_reviewed_delivery_version: sum_pass.latest_reviewed_delivery_version,
                    latest_valid_verdict: sum_pass.latest_valid_verdict,
                    valid_rejection_count: sum_pass.valid_rejection_count,
                    requires_engineering_review: true,
                    subject_to_breaker: true,
                    has_valid_escalation_recipient: true,
                })
                .unwrap(),
                ReviewCircuitBreakerAction::Allow,
                "{MAX_REVIEW_REJECT_ROUNDS} rejections then PASS must clear breaker on {surface:?}"
            );
        }

        // 3) Delivery version bump after PASS invalidates old receipt (StaleDeliveryVersion)
        //    while keeping TaskCreateSubtask open so a fresh Reviewer can review v3!
        let valid_report = ReviewReportFileFact::Valid {
            path: "/tmp/rev.md".into(),
            bytes: 120,
        };
        let stale_after_pass =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-1",
                target_task_id: Some("task-1"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 3,
                rejected_rounds: sum_pass.valid_rejection_count,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: rejs_then_pass.last().unwrap().clone(),
                    report_fact: valid_report,
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(matches!(
            stale_after_pass,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::StaleDeliveryVersion,
                ..
            }
        ));
    }

    #[test]
    fn unified_acceptance_handles_parent_only_children_and_exempt_without_runtime_bypass() {
        let child_rec = ReviewReceipt {
            receipt_id: "rev-child-1".into(),
            review_ticket_id: None,
            reviewer_task_id: "task-rev-child".into(),
            reviewed_task_id: Some("task-child-1".into()),
            reviewed_delivery_version: Some(1),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "ok".into(),
            summary: "verified".into(),
            report_path: Some("/tmp/child-rev.md".into()),
            issued_at: "2026-12-13T00:00:00Z".into(),
        };

        // 1) Interactive settlement with all delegated engineering children passing derives
        //    `verified_delivered` without requiring caller alignment, while SystemReconcile stays strict.
        let parent_inv_only =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-parent",
                target_task_id: Some("task-parent"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                delivery_outcome: Some(DeliveryOutcome::InvestigatedOnly),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: Some(child_rec.clone()),
                },
            });
        assert!(matches!(
            parent_inv_only,
            EngineeringDeliveryAcceptanceVerdict::Allow { .. }
        ));

        let reconcile_inv_only =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::SystemReconcile,
                subject_label: "task-parent",
                target_task_id: Some("task-parent"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                delivery_outcome: Some(DeliveryOutcome::InvestigatedOnly),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: Some(child_rec.clone()),
                },
            });
        assert!(matches!(
            reconcile_inv_only,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                ..
            }
        ));

        // 2) Parent with `VerifiedDelivered` and no own edits/receipt passes via delegated child fact.
        let parent_verified =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-parent",
                target_task_id: Some("task-parent"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: Some(child_rec.clone()),
                },
            });
        assert_eq!(
            parent_verified,
            EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: Some(child_rec),
            }
        );

        // 3) Exempt task without deliveryOutcome passes on TaskCloseSucceeded via table row (no runtime bypass).
        let exempt_close =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-simple",
                target_task_id: Some("task-simple"),
                requires_engineering_review: false,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::Exempt,
                delivery_outcome: None,
                has_code_or_file_changes: false,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(exempt_close.is_allowed());
    }

    #[test]
    fn review_tier_policy_table_and_l0_l1_l2_acceptance_rules_work_uniformly() {
        // 1) Exhaustive completeness & disjointness over all 32 boolean combinations.
        for touches_high_risk_surface in [false, true] {
            for has_recorded_paths in [false, true] {
                for is_docs_or_config_only in [false, true] {
                    for changed_file_count_le_3 in [false, true] {
                        for has_mechanical_verification in [false, true] {
                            let res = evaluate_review_tier(ReviewTierFacts {
                                has_recorded_paths,
                                touches_high_risk_surface,
                                is_docs_or_config_only,
                                changed_file_count_le_3,
                                has_mechanical_verification,
                            });
                            assert!(res.is_ok(), "unique rule required for combination: {res:?}");
                        }
                    }
                }
            }
        }

        // 2) Path classification cases.
        assert_eq!(
            classify_review_tier_from_paths(&[], true).unwrap(),
            ReviewTier::L1ConsolidatedRoot
        );
        assert_eq!(
            classify_review_tier_from_paths(
                &["docs/guide.md".into(), "docs/notes.txt".into()],
                false
            )
            .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-runtime/src/inbox.rs".into()], true)
                .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-runtime/src/inbox.rs".into()], false)
                .unwrap(),
            ReviewTier::L1ConsolidatedRoot
        );
        assert_eq!(
            classify_review_tier_from_paths(
                &[
                    "a.rs".into(),
                    "b.rs".into(),
                    "c.rs".into(),
                    "d.rs".into(),
                ],
                true
            )
            .unwrap(),
            ReviewTier::L1ConsolidatedRoot
        );
        assert_eq!(
            classify_review_tier_from_paths(
                &["crates/ha-operators/src/subjects/s5_turn_verification.rs".into()],
                true
            )
            .unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-config/src/op_contract_table.rs".into()], true)
                .unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-store/src/lib.rs".into()], true).unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            classify_review_tier_from_paths(&["Cargo.toml".into()], true).unwrap(),
            ReviewTier::L2MandatoryFull
        );

        // 3) L0 exempts RequiredOnEngineeringDelivery without receipt; L1 & L2 require receipt.
        let l0_allowed =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-l0",
                target_task_id: Some("task-l0"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L0MechanicalExempt,
                dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(l0_allowed.is_allowed(), "{l0_allowed:?}");

        for tier in [ReviewTier::L1ConsolidatedRoot, ReviewTier::L2MandatoryFull] {
            let denied =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "task-needs-rev",
                    target_task_id: Some("task-needs-rev"),
                    requires_engineering_review: true,
                    review_tier: tier,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 1,
                    rejected_rounds: 0,
                    latest_receipt: None,
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                });
            assert!(matches!(
                denied,
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                    ..
                }
            ));
        }

        // 4) Journal verification extraction: edit -> verify -> checkpoint preserves proof;
        //    subsequent edit invalidates earlier verification proof.
        use serde_json::json;
        use std::collections::BTreeMap;
        let mk_ev = |seq: u64, kind: &str, pairs: Vec<(&str, serde_json::Value)>| JournalEntry {
            seq,
            ts: "2026-12-17T00:00:00Z".into(),
            kind: kind.into(),
            data: pairs
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect::<BTreeMap<_, _>>(),
        };
        let verified_then_ckpt = vec![
            mk_ev(
                1,
                "tool.result",
                vec![("callId", json!("c1")), ("name", json!("edit_file")), ("ok", json!(true))],
            ),
            mk_ev(
                2,
                "tool.call",
                vec![
                    ("callId", json!("c2")),
                    ("name", json!("exec_command")),
                    ("arguments", json!({"command": "cargo check && cargo test -p ha-operators"})),
                ],
            ),
            mk_ev(
                3,
                "tool.result",
                vec![("callId", json!("c2")), ("name", json!("exec_command")), ("ok", json!(true))],
            ),
            mk_ev(
                4,
                "checkpoint",
                vec![("compressed", json!({"fileChanges": [{"path": "crates/a.rs"}]}))],
            ),
        ];
        let ext_ok = extract_latest_verification_from_events(&verified_then_ckpt);
        assert!(matches!(ext_ok, Some((true, ref s)) if s.contains("cargo check")), "{ext_ok:?}");

        let edited_after_verify = vec![
            verified_then_ckpt[1].clone(),
            verified_then_ckpt[2].clone(),
            mk_ev(
                5,
                "tool.result",
                vec![("callId", json!("c3")), ("name", json!("write_file")), ("ok", json!(true))],
            ),
        ];
        assert_eq!(extract_latest_verification_from_events(&edited_after_verify), None);
    }
}
