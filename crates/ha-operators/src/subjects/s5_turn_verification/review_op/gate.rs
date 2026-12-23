// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::cmp;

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
    let matches_opt = |rule_val: Option<bool>, actual: bool| rule_val.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &(REVIEW_GATE_POLICY_TABLE).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            {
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
            }
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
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
    let matches_opt = |expected: Option<bool>, actual: bool| expected.is_none_or(|v| v == actual);
    let source = appsdk_table_engine::decide(
        &(DISPATCH_REVIEW_POLICY_SOURCE_TABLE)
            .iter()
            .collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let rule = *__r;
            {
                matches_opt(rule.has_canonical_kind, has_canonical_kind)
                    && matches_opt(rule.has_ticket_kind, has_ticket_kind)
                    && matches_opt(rule.has_task_kind, has_task_kind)
            }
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .ok_or_else(|| {
        "DISPATCH_REVIEW_POLICY_SOURCE_TABLE decision rejected: no matching row".to_string()
    })?;
    cmp::eq(source.source, DispatchReviewPolicySource::CanonicalKind)
        .then(|| {
            canonical
                .map(|row| row.review_policy)
                .ok_or_else(|| "canonical dispatch review policy fact disappeared".to_string())
        })
        .or_else(|| {
            cmp::eq(source.source, DispatchReviewPolicySource::TicketKind).then(|| {
                ticket
                    .map(|row| row.review_policy)
                    .ok_or_else(|| "Ticket review policy fact disappeared".to_string())
            })
        })
        .or_else(|| {
            cmp::eq(source.source, DispatchReviewPolicySource::TaskKind).then(|| {
                task.map(|row| row.review_policy)
                    .ok_or_else(|| "Task review policy fact disappeared".to_string())
            })
        })
        .or_else(|| {
            cmp::eq(source.source, DispatchReviewPolicySource::Exempt)
                .then_some(Ok(DispatchReviewPolicy::Exempt))
        })
        .unwrap_or_else(|| {
            Err(
                "DISPATCH_REVIEW_POLICY_SOURCE_TABLE decision rejected: no matching row"
                    .to_string(),
            )
        })
}
