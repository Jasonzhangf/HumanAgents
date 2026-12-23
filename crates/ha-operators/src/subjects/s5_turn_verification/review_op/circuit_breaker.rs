// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::parse_gate;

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
    let target = parse_gate::first_non_empty(&[target_task_id.as_deref()]);
    let mut latest_valid_verdict = LatestReviewVerdict::None;
    let mut latest_reviewed_delivery_version: Option<u64> = None;
    let mut valid_rejection_count: usize = 0;
    let mut max_rejected_version: Option<u64> = None;

    for rec in receipts {
        let outcome = crate::shared_chips::shared_evaluate_review_receipt(
            rec,
            target.unwrap_or(""),
            rec.reviewed_delivery_version.unwrap_or(0),
        );
        let Some(()) = (!target.is_some_and(|_| outcome.is_self_signed)).then_some(()) else {
            continue;
        };
        let has_explicit_target = rec
            .reviewed_task_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let Some(()) =
            (!(target.is_some() && has_explicit_target && !outcome.target_matches)).then_some(())
        else {
            continue;
        };
        outcome
            .is_approved_verdict
            .then(|| {
                let supersedes_rejections = rec
                    .reviewed_delivery_version
                    .zip(max_rejected_version)
                    .is_none_or(|(ok_ver, rej_ver)| ok_ver >= rej_ver);
                supersedes_rejections.then(|| {
                    latest_valid_verdict = LatestReviewVerdict::Ok;
                    latest_reviewed_delivery_version = rec.reviewed_delivery_version;
                    valid_rejection_count = 0;
                    max_rejected_version = None;
                });
            })
            .unwrap_or_default();
        (!outcome.is_approved_verdict)
            .then(|| {
                latest_valid_verdict = LatestReviewVerdict::Rejected;
                latest_reviewed_delivery_version = rec.reviewed_delivery_version;
                valid_rejection_count = valid_rejection_count.saturating_add(1);
                rec.reviewed_delivery_version.into_iter().for_each(|v| {
                    max_rejected_version = Some(max_rejected_version.map_or(v, |cur| cur.max(v)));
                });
            })
            .unwrap_or_default();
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
    let m_bool = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let m_surface = |opt: Option<ReviewCircuitBreakerSurface>,
                     actual: ReviewCircuitBreakerSurface| {
        opt.is_none_or(|v| v == actual)
    };
    let m_verdict = |opt: Option<LatestReviewVerdict>, actual: LatestReviewVerdict| {
        opt.is_none_or(|v| v == actual)
    };
    let _ = (
        facts.current_delivery_version,
        facts.latest_reviewed_delivery_version,
    );

    let row = find_rule(REVIEW_CIRCUIT_BREAKER_TABLE, |r| {
        m_surface(r.surface, facts.surface)
            && m_bool(
                r.requires_engineering_review,
                facts.requires_engineering_review,
            )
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
    (action == ReviewCircuitBreakerAction::BlockSubtaskAndEscalate)
        .then(|| {
            format_agent_error(
                AgentErrorCode::OperationFailed,
                &format!(
                    "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限）：禁止继续自动重派子任务自旋。请立即调用 turn.end(outcome=\"failed\", summary=\"...\") 或 ask.agent(question=\"...\") 交回上级裁决。",
                    MAX_REVIEW_REJECT_ROUNDS
                ),
            )
        })
        .or_else(|| {
            (action == ReviewCircuitBreakerAction::BlockSubtaskNoRecipient).then(|| {
                format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!(
                        "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限）且当前任务缺少有效上级交回接收方：禁止继续自动重派子任务自旋，亦不得伪造人类审批；请显式处理失败或由具备权限的入口发起人工确认。",
                        MAX_REVIEW_REJECT_ROUNDS
                    ),
                )
            })
        })
        .or_else(|| {
            (action == ReviewCircuitBreakerAction::DenyTurnEndNoRecipient).then(|| {
                format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!(
                        "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限），但当前任务缺少有效上级交回接收方，无法通过 turn.end 自动上交；请显式关闭失败或联系有效上级处理。",
                        MAX_REVIEW_REJECT_ROUNDS
                    ),
                )
            })
        })
        .or_else(|| {
            (action == ReviewCircuitBreakerAction::DenyDeliveryAcceptance).then(|| {
                format_agent_error(
                    AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "审查打回次数熔断（当前轮次已累计 {valid_rejection_count} 轮，已达 {} 轮上限），拒绝通过交付验收。",
                        MAX_REVIEW_REJECT_ROUNDS
                    ),
                )
            })
        })
        .unwrap_or_default()
}
