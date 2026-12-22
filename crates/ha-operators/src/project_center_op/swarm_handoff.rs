// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, mux};

// ---------------------------------------------------------------------------
// 5. Hybrid Swarm Board Peer Handoff Table (`HYBRID_BOARD_HANDOFF_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridHandoffActorRole {
    Worker,
    Reviewer,
    Other,
}

impl HybridHandoffActorRole {
    pub fn from_subagent_role(role: Option<SubagentRole>) -> Self {
        cmp::eq(role, Some(SubagentRole::Worker))
            .then_some(Self::Worker)
            .or_else(|| cmp::eq(role, Some(SubagentRole::Reviewer)).then_some(Self::Reviewer))
            .unwrap_or(Self::Other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridReviewVerdict {
    None,
    Ok,
    Rejected,
}

impl HybridReviewVerdict {
    pub fn from_opt(verdict: Option<&str>) -> Self {
        let trimmed = verdict.map(str::trim);
        let is_ok = trimmed.is_some_and(|v| v.eq_ignore_ascii_case("ok"));
        let is_rejected = trimmed.is_some_and(|v| v.eq_ignore_ascii_case("rejected"));
        mux::mux2(
            is_ok,
            Self::Ok,
            mux::mux2(is_rejected, Self::Rejected, Self::None),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridBoardHandoffAction {
    NotApplicable,
    WakeLeader,
}

impl HybridBoardHandoffAction {
    pub fn as_str(self) -> &'static str {
        const NAMES: [&str; 2] = ["not_applicable", "wake_leader"];
        NAMES[self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridBoardHandoffFacts {
    pub actor_role: HybridHandoffActorRole,
    pub outcome_succeeded: bool,
    pub delivery_outcome_pending_review: bool,
    pub review_verdict: HybridReviewVerdict,
    pub rejection_breaker_tripped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridBoardHandoffRule {
    pub actor_role: HybridHandoffActorRole,
    pub outcome_succeeded: Option<bool>,
    pub delivery_outcome_pending_review: Option<bool>,
    pub review_verdict: Option<HybridReviewVerdict>,
    pub rejection_breaker_tripped: Option<bool>,
    pub action: HybridBoardHandoffAction,
}

// Single-track closeout-only Reviewer handoff table evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Intermediate Worker<->Reviewer peer-to-peer bypass is completely ablated:
//   - All Worker & Reviewer completions return strictly to Leader (`WakeLeader`), who integrates
//     slices and dispatches at most ONE consolidated closeout Reviewer for L1/L2 (L0 exempt).
//   - Non-Worker/Reviewer subagents return `NotApplicable`.
// @table:decisions object=HybridBoardHandoff module=project_center_op
pub const HYBRID_BOARD_HANDOFF_TABLE: &[HybridBoardHandoffRule] = &[
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Other,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::NotApplicable,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
];

pub(crate) fn evaluate_hybrid_board_handoff_with_table(
    facts: HybridBoardHandoffFacts,
    rules: &[HybridBoardHandoffRule],
) -> Result<HybridBoardHandoffAction, String> {
    let row = appsdk_table_engine::find_rule(rules, |r| {
        r.actor_role == facts.actor_role
            && opt_eq(r.outcome_succeeded, facts.outcome_succeeded)
            && opt_eq(
                r.delivery_outcome_pending_review,
                facts.delivery_outcome_pending_review,
            )
            && opt_eq(r.review_verdict, facts.review_verdict)
            && opt_eq(r.rejection_breaker_tripped, facts.rejection_breaker_tripped)
    })
    .map_err(|code| format!("HYBRID_BOARD_HANDOFF_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("HYBRID_BOARD_HANDOFF_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

pub fn evaluate_hybrid_board_handoff(
    facts: HybridBoardHandoffFacts,
) -> Result<HybridBoardHandoffAction, String> {
    evaluate_hybrid_board_handoff_with_table(facts, HYBRID_BOARD_HANDOFF_TABLE)
}
