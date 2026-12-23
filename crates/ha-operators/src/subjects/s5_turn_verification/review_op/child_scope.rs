use super::*;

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
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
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
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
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
