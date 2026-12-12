use crate::fsm::{format_agent_error, AgentErrorCode};
use ha_types::{ReviewReceipt, SubagentRole, TaskSnapshot, TaskStage, MAX_REVIEW_REJECT_ROUNDS};
use serde::Serialize;
use std::path::Path;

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

/// @table:review_gate_policy
/// Single authoritative table deciding whether a task requires an independent Reviewer
/// `ReviewReceipt(verdict="ok")` + standalone `.md` report before acceptance/close.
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

pub fn evaluate_review_gate_requirement(facts: ReviewGateFacts) -> ReviewGateRequirement {
    let matches_opt = |rule_val: Option<bool>, actual: bool| rule_val.map_or(true, |v| v == actual);
    REVIEW_GATE_POLICY_TABLE
        .iter()
        .find(|r| {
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
        .unwrap_or(ReviewGateRequirement::Exempt)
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
pub const ENGINEERING_CHILD_CLASSIFICATION_TABLE: &[EngineeringChildRule] = &[
    EngineeringChildRule {
        is_archived_or_unrelated: Some(true),
        is_write_scoped_worker: None,
        skips_gate_by_kind: None,
        requires_gate_by_kind: None,
        is_non_subagent_with_file_changes: None,
        is_engineering_child: false,
    },
    // A write-scoped Worker always delivers engineering changes regardless of carrier kind.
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
) -> bool {
    let facts = EngineeringChildFacts {
        is_archived_or_unrelated: child.archived || child.parent_task_id.as_deref() != Some(parent_tid),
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
    ENGINEERING_CHILD_CLASSIFICATION_TABLE
        .iter()
        .find(|r| {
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
        .unwrap_or(false)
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
    pub requires_plan_and_review: Option<bool>,
    pub is_leaf_subagent: Option<bool>,
    pub parent_is_implicit_orchestrator: Option<bool>,
    pub scope: ReviewReceiptGateScope,
}

// @table:decisions object=ReviewReceiptGateScope module=review_op
pub const REVIEW_RECEIPT_GATE_SCOPE_TABLE: &[ReviewReceiptGateScopeRule] = &[
    ReviewReceiptGateScopeRule {
        requires_plan_and_review: Some(false),
        is_leaf_subagent: None,
        parent_is_implicit_orchestrator: None,
        scope: ReviewReceiptGateScope::Exempt,
    },
    ReviewReceiptGateScopeRule {
        requires_plan_and_review: Some(true),
        is_leaf_subagent: Some(true),
        parent_is_implicit_orchestrator: None,
        scope: ReviewReceiptGateScope::Exempt,
    },
    ReviewReceiptGateScopeRule {
        requires_plan_and_review: Some(true),
        is_leaf_subagent: Some(false),
        parent_is_implicit_orchestrator: Some(true),
        scope: ReviewReceiptGateScope::Exempt,
    },
    ReviewReceiptGateScopeRule {
        requires_plan_and_review: Some(true),
        is_leaf_subagent: Some(false),
        parent_is_implicit_orchestrator: Some(false),
        scope: ReviewReceiptGateScope::EnforceReceiptCheck,
    },
];

pub fn evaluate_review_receipt_gate_scope(
    facts: ReviewReceiptGateScopeFacts,
) -> ReviewReceiptGateScope {
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    REVIEW_RECEIPT_GATE_SCOPE_TABLE
        .iter()
        .find(|r| {
            m(r.requires_plan_and_review, facts.requires_plan_and_review)
                && m(r.is_leaf_subagent, facts.is_leaf_subagent)
                && m(
                    r.parent_is_implicit_orchestrator,
                    facts.parent_is_implicit_orchestrator,
                )
        })
        .map(|r| r.scope)
        .unwrap_or(ReviewReceiptGateScope::Exempt)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiptVerdictDisposition {
    ValidateReportFile,
    RejectBreakerTripped,
    RejectNeedsRework,
    RejectMissingReportPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReceiptVerdictRule {
    verdict_is_ok: Option<bool>,
    breaker_tripped: Option<bool>,
    has_report_path: Option<bool>,
    disposition: ReceiptVerdictDisposition,
}

// @table:decisions object=ReviewReceiptVerdictCheck module=review_op
const REVIEW_RECEIPT_VERDICT_TABLE: &[ReceiptVerdictRule] = &[
    ReceiptVerdictRule {
        verdict_is_ok: Some(false),
        breaker_tripped: Some(true),
        has_report_path: None,
        disposition: ReceiptVerdictDisposition::RejectBreakerTripped,
    },
    ReceiptVerdictRule {
        verdict_is_ok: Some(false),
        breaker_tripped: Some(false),
        has_report_path: None,
        disposition: ReceiptVerdictDisposition::RejectNeedsRework,
    },
    ReceiptVerdictRule {
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        has_report_path: Some(false),
        disposition: ReceiptVerdictDisposition::RejectMissingReportPath,
    },
    ReceiptVerdictRule {
        verdict_is_ok: Some(true),
        breaker_tripped: None,
        has_report_path: Some(true),
        disposition: ReceiptVerdictDisposition::ValidateReportFile,
    },
];

/// Verifies a `ReviewReceipt` strictly via `REVIEW_RECEIPT_VERDICT_TABLE` + `validate_review_report_file`.
pub fn verify_review_receipt_against_table(
    rec: &ReviewReceipt,
    rejected_rounds: usize,
) -> Result<ReviewReceipt, String> {
    let verdict_is_ok = rec.verdict == "ok";
    let breaker_tripped = rejected_rounds >= MAX_REVIEW_REJECT_ROUNDS;
    let has_report_path = rec.report_path.is_some();
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let disp = REVIEW_RECEIPT_VERDICT_TABLE
        .iter()
        .find(|r| {
            m(r.verdict_is_ok, verdict_is_ok)
                && m(r.breaker_tripped, breaker_tripped)
                && m(r.has_report_path, has_report_path)
        })
        .map(|r| r.disposition)
        .unwrap_or(ReceiptVerdictDisposition::RejectNeedsRework);

    let report_hint = rec
        .report_path
        .as_deref()
        .map(|p| format!("（独立审查报告：`{p}`）"))
        .unwrap_or_default();
    match disp {
        ReceiptVerdictDisposition::RejectBreakerTripped => Err(format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 验收门禁拒绝] 当前阶段：审查已累计打回 {rejected_rounds} 轮（已达 {} 轮熔断上限，禁止继续重派 Reviewer / Worker）。最新独立 Review（{} / {}）结论为 `{}`{}，未通过审查严禁标记为已解决。\n可选下一步：\n1. 调用 `turn.end(outcome=\"failed\", summary=\"...\")` 或 `ask.agent(question=\"...\")` 将核心分歧与最小可行方案交回显式 Agent / CEO 裁决；\n2. 若确认工单作废或无法继续，调用 `ticket.reject(reason=\"...\")` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                MAX_REVIEW_REJECT_ROUNDS,
                rec.receipt_id,
                rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                rec.verdict,
                report_hint
            ),
        )),
        ReceiptVerdictDisposition::RejectNeedsRework => Err(format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 验收门禁拒绝] 当前阶段：审查打回待返工。最新独立 Review（{} / {}）结论为 `{}`{}，尚未通过。\n可选下一步：\n1. 按审查报告逐项修复问题并验证后，重新派发 `task.create(subagentRole=\"reviewer\")` 生成新的独立 `.md` 报告并取得 `verdict=\"ok\"`；\n2. 若连续 2 轮未收敛或确认无法继续，使用 `ticket.reject(reason=\"...\")` 或 `turn.end(outcome=\"failed\", ...)` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                rec.receipt_id,
                rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                rec.verdict,
                report_hint
            ),
        )),
        ReceiptVerdictDisposition::RejectMissingReportPath => Err(format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 验收门禁拒绝] 审查回执 `{}` 缺少独立 `.md` 报告路径 `reportPath`（严禁内联文本代替报告）。\n可选下一步：\n1. 派发独立只读 Reviewer `task.create(subagentRole=\"reviewer\")`，由 Reviewer 调用 `review.write_report` 生成独立 `.md` 报告并 `turn.end(outcome=\"succeeded\", verdict=\"ok\", reportPath=\"...\")` 后重新交付；\n2. 若本单已过时/重复，改用 `ticket.reject(reason=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）",
                rec.receipt_id
            ),
        )),
        ReceiptVerdictDisposition::ValidateReportFile => {
            let rp = rec.report_path.as_deref().unwrap_or("");
            validate_review_report_file(rp).map_err(|e| {
                format_agent_error(
                    AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "[ERP 验收门禁拒绝] 审查回执 `{}` 的独立 `.md` 报告校验失败：{e}\n请重新派发独立 Reviewer 调用 `review.write_report` 生成有效 `.md` 报告并签发回执。",
                        rec.receipt_id
                    ),
                )
            })?;
            Ok(rec.clone())
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Ownership Return Disposition & Verdict Synonym Tables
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
) -> OwnershipReturnDisposition {
    let outcome_is_failed = outcome == "failed";
    let outcome_is_stopped = outcome == "stopped";
    let is_leaf_subagent = subagent_role.is_some();
    let is_reviewer_subagent = subagent_role == Some(SubagentRole::Reviewer);
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    OWNERSHIP_RETURN_DISPOSITION_TABLE
        .iter()
        .find(|r| {
            m(r.outcome_is_failed, outcome_is_failed)
                && m(r.outcome_is_stopped, outcome_is_stopped)
                && m(r.is_leaf_subagent, is_leaf_subagent)
                && m(r.is_reviewer_subagent, is_reviewer_subagent)
        })
        .map(|r| r.disposition)
        .unwrap_or(OWNERSHIP_RETURN_DISPOSITION_TABLE[5].disposition)
}

// @table:protocols object=ReviewVerdictSynonym module=review_op
const REVIEW_VERDICT_SYNONYM_TABLE: &[(&[&str], &str)] = &[
    (
        &["rejected", "reject", "failed", "fail", "blocked", "block"],
        "rejected",
    ),
    (&["ok", "pass", "passed", "approved", "approve"], "ok"),
];

/// Pure validator enforcing the standalone `.md` review report contract (no inline-only prose).
pub fn validate_review_report_file(path: &str) -> Result<String, String> {
    let clean = path.trim();
    if clean.is_empty() {
        return Err(
            "独立 Review 必须提供独立 .md 审查报告路径（reportPath），严禁仅用内联文本代替审查报告。"
                .to_string(),
        );
    }
    if !clean.to_ascii_lowercase().ends_with(".md") {
        return Err(format!(
            "审查报告必须是独立 .md 文件（收到 `{clean}`），严禁内联正文或非 Markdown 路径。"
        ));
    }
    let p = Path::new(clean);
    if !p.is_file() {
        return Err(format!(
            "审查报告文件不存在：`{clean}`。请先调用 review.write_report 落盘独立 .md 审查报告。"
        ));
    }
    let body = std::fs::read_to_string(p).map_err(|e| format!("无法读取审查报告 `{clean}`：{e}"))?;
    if body.trim().len() < MIN_REVIEW_REPORT_BYTES {
        return Err(format!(
            "审查报告内容过短（< {MIN_REVIEW_REPORT_BYTES} 字节）：`{clean}`，请写入包含核查文件、实测证据与结论的完整 .md 报告。"
        ));
    }
    Ok(clean.to_string())
}

/// Resolves a structured review verdict strictly via `REVIEW_VERDICT_SYNONYM_TABLE`.
pub fn resolve_review_verdict(explicit_verdict: Option<&str>, outcome: &str) -> &'static str {
    if let Some(raw) = explicit_verdict.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        for &(synonyms, canonical) in REVIEW_VERDICT_SYNONYM_TABLE {
            if synonyms.contains(&lower.as_str()) {
                return canonical;
            }
        }
    }
    if outcome != "succeeded" {
        "rejected"
    } else {
        "ok"
    }
}

/// Pure operator that builds an unforgeable runtime `ReviewReceipt` from a completed reviewer task.
pub fn build_review_receipt(
    reviewer_snap: &TaskSnapshot,
    reviewer_holder: &str,
    outcome: &str,
    explicit_verdict: Option<&str>,
    summary_note: &str,
    report_path: Option<&str>,
) -> ReviewReceipt {
    let verdict = resolve_review_verdict(explicit_verdict, outcome);
    ReviewReceipt {
        receipt_id: format!("rev-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        review_ticket_id: reviewer_snap.ticket_id.clone(),
        reviewer_task_id: reviewer_snap.task_id.clone(),
        reviewer_agent_key: reviewer_holder.to_string(),
        reviewer_provider: reviewer_snap.provider_id.clone(),
        reviewer_model: reviewer_snap.model_override.clone(),
        verdict: verdict.to_string(),
        summary: summary_note.chars().take(400).collect(),
        report_path: report_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        issued_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_verdict_takes_precedence_over_prose_and_outcome() {
        assert_eq!(resolve_review_verdict(Some("rejected"), "succeeded"), "rejected");
        assert_eq!(resolve_review_verdict(Some("ok"), "failed"), "ok");
        assert_eq!(resolve_review_verdict(None, "failed"), "rejected");
        assert_eq!(resolve_review_verdict(None, "succeeded"), "ok");
    }

    #[test]
    fn ownership_return_and_gate_scope_tables_cover_leaf_and_orchestrator_cases() {
        let rev_fail = evaluate_ownership_return_disposition("failed", Some(SubagentRole::Reviewer));
        assert_eq!(rev_fail.target_stage, TaskStage::Closed);
        assert_eq!(rev_fail.handoff_reason, "reviewer_rejected_return_to_parent");

        let imp_ok = evaluate_ownership_return_disposition("succeeded", None);
        assert_eq!(imp_ok.target_stage, TaskStage::ReadyForReview);
        assert_eq!(imp_ok.handoff_reason, "execution_completed_return_to_creator");

        let stopped = evaluate_ownership_return_disposition("stopped", None);
        assert_eq!(stopped.target_stage, TaskStage::Closed);
        assert_eq!(stopped.delivery_card_status, "stopped");

        assert_eq!(
            evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
                requires_plan_and_review: true,
                is_leaf_subagent: false,
                parent_is_implicit_orchestrator: false,
            }),
            ReviewReceiptGateScope::EnforceReceiptCheck
        );
        assert_eq!(
            evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
                requires_plan_and_review: true,
                is_leaf_subagent: false,
                parent_is_implicit_orchestrator: true,
            }),
            ReviewReceiptGateScope::Exempt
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
