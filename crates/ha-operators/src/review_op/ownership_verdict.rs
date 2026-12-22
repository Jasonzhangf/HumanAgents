// @chip:circuit-pure
use super::*;

// ---------------------------------------------------------------------------
// 4. Ownership Return Disposition & Verdict Synonym Tables
// ---------------------------------------------------------------------------
use pipeline_runtime::operators::parse_gate;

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
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &OWNERSHIP_RETURN_DISPOSITION_TABLE
            .iter()
            .collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            {
                m(r.outcome_is_failed, outcome_is_failed)
                    && m(r.outcome_is_stopped, outcome_is_stopped)
                    && m(r.is_leaf_subagent, is_leaf_subagent)
                    && m(r.is_reviewer_subagent, is_reviewer_subagent)
            }
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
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

pub(crate) fn review_receipt_outcome_is_issuable(outcome: &str) -> Result<Option<bool>, String> {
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
    let issuable = review_receipt_outcome_is_issuable(outcome)?.unwrap_or(false);
    let Some(()) = issuable.then_some(()) else {
        return Ok(None);
    };
    let Some(raw) = parse_gate::first_non_empty(&[explicit_verdict.as_deref()]) else {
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
