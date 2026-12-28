// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, mux};
use super::*;

// ---------------------------------------------------------------------------
// 5. S5ReviewTierPlanChip: declarative review-tier + delegated-children gate plan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewTierPlanMode {
    TaskPaths,
    PendingEdits,
    RemoteReceipt,
    TicketLinked,
    TicketDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReviewTierDelegationFacts {
    pub scope_exempt: bool,
    pub has_live_children_or_delegations: bool,
    pub pending_edits: bool,
    pub has_own_edits: bool,
    pub has_receipts: bool,
    pub has_direct_eng_children: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewTierPlanRequest {
    pub mode: ReviewTierPlanMode,
    pub has_recorded_paths: bool,
    pub touches_high_risk_surface: bool,
    pub is_docs_or_config_only: bool,
    pub changed_file_count_le_3: bool,
    pub has_mechanical_verification: bool,
    pub precomputed_tier: ReviewTier,
    pub delegation: ReviewTierDelegationFacts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewTierPlanDecision {
    pub tier: ReviewTier,
    pub evaluate_delegated_children: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewTierModeRoute {
    EvaluateFacts,
    PendingEdits,
    RemoteReceipt,
    Precomputed,
    DefaultL1,
}

// @table:decisions object=ReviewTierMode module=s5_turn_verification
const REVIEW_TIER_MODE_TABLE: &[(ReviewTierPlanMode, ReviewTierModeRoute)] = &[
    (ReviewTierPlanMode::TaskPaths, ReviewTierModeRoute::EvaluateFacts),
    (ReviewTierPlanMode::PendingEdits, ReviewTierModeRoute::PendingEdits),
    (ReviewTierPlanMode::RemoteReceipt, ReviewTierModeRoute::RemoteReceipt),
    (ReviewTierPlanMode::TicketLinked, ReviewTierModeRoute::Precomputed),
    (ReviewTierPlanMode::TicketDefault, ReviewTierModeRoute::DefaultL1),
];

// Non-table constant allowlist of delegation-gate masks that clear review.
const REVIEW_DELEGATION_GATE_TABLE: &[u8] = &[0b111111];

/// Typed cold policy slot for `S5ReviewTierPlan`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct S5ReviewTierPlanPolicyTable;

fn plan_review_tier_step(
    _policy: &S5ReviewTierPlanPolicyTable,
    req: ReviewTierPlanRequest,
) -> Result<(ReviewTierPlanRequest, ReviewTier), String> {
    let rule = appsdk_table_engine::find_rule(REVIEW_TIER_MODE_TABLE, |r| r.0 == req.mode)
        .map_err(str::to_string)?
        .ok_or_else(|| "REVIEW_TIER_MODE_TABLE missing mode".to_string())?;
    let tier = mux::mux2_lazy(
        cmp::eq(rule.1, ReviewTierModeRoute::EvaluateFacts),
        req,
        |req| {
            crate::review_op::evaluate_review_tier(crate::review_op::ReviewTierFacts {
                has_recorded_paths: req.has_recorded_paths,
                touches_high_risk_surface: req.touches_high_risk_surface,
                is_docs_or_config_only: req.is_docs_or_config_only,
                changed_file_count_le_3: req.changed_file_count_le_3,
                has_mechanical_verification: req.has_mechanical_verification,
            })
        },
        |req| {
            Ok(mux::priority_mux(
                [
                    (
                        cmp::eq(rule.1, ReviewTierModeRoute::RemoteReceipt),
                        ReviewTier::L2MandatoryFull,
                    ),
                    (
                        cmp::eq(rule.1, ReviewTierModeRoute::Precomputed),
                        req.precomputed_tier,
                    ),
                ],
                ReviewTier::L1ConsolidatedRoot,
            ))
        },
    )?;
    Ok((req, tier))
}

fn decide_review_delegation_step(
    _policy: &S5ReviewTierPlanPolicyTable,
    (req, tier): (ReviewTierPlanRequest, ReviewTier),
) -> Result<ReviewTierPlanDecision, String> {
    let d = req.delegation;
    let mask = (u8::from(!d.scope_exempt))
        | (u8::from(!d.has_live_children_or_delegations) << 1)
        | (u8::from(!d.pending_edits) << 2)
        | (u8::from(!d.has_own_edits) << 3)
        | (u8::from(!d.has_receipts) << 4)
        | (u8::from(d.has_direct_eng_children) << 5);
    let evaluate = REVIEW_DELEGATION_GATE_TABLE.contains(&mask);
    Ok(ReviewTierPlanDecision {
        tier,
        evaluate_delegated_children: evaluate,
    })
}

pub const CHIP_CHAIN_S5_REVIEW_TIER_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S5ReviewTierPlan",
    "review_tier_plan_request",
    "review_tier_plan_decision",
    [
        ChipStepSpec::new("PlanReviewTier", "review_tier_plan_request", "planned_review_tier", Effect::Pure),
        ChipStepSpec::new("EvaluateReviewDelegationGate", "planned_review_tier", "review_tier_plan_decision", Effect::Pure),
    ],
);

/// Compile-time wired review-tier + delegation gate chip (`S5ReviewTierPlan`).

pub fn s5_review_tier_plan() -> impl CompositeChip<S5ReviewTierPlanPolicyTable, ReviewTierPlanRequest, ReviewTierPlanDecision> {
    Chain2::new(
        &CHIP_CHAIN_S5_REVIEW_TIER_PLAN,
        plan_review_tier_step,
        decide_review_delegation_step,
    )
}
