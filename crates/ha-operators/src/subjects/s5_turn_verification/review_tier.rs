// @chip:circuit-pure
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

#[derive(Debug, Clone, Copy)]
struct ReviewTierModeRule {
    mode: ReviewTierPlanMode,
    route: ReviewTierModeRoute,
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
const REVIEW_TIER_MODE_TABLE: &[ReviewTierModeRule] = &[
    ReviewTierModeRule { mode: ReviewTierPlanMode::TaskPaths, route: ReviewTierModeRoute::EvaluateFacts },
    ReviewTierModeRule { mode: ReviewTierPlanMode::PendingEdits, route: ReviewTierModeRoute::PendingEdits },
    ReviewTierModeRule { mode: ReviewTierPlanMode::RemoteReceipt, route: ReviewTierModeRoute::RemoteReceipt },
    ReviewTierModeRule { mode: ReviewTierPlanMode::TicketLinked, route: ReviewTierModeRoute::Precomputed },
    ReviewTierModeRule { mode: ReviewTierPlanMode::TicketDefault, route: ReviewTierModeRoute::DefaultL1 },
];

// @table:decisions object=ReviewDelegationGate module=s5_turn_verification
const REVIEW_DELEGATION_GATE_TABLE: &[ReviewDelegationGateRule] = &[
    ReviewDelegationGateRule { required_mask: 0b111111, evaluate: true },
];

#[derive(Debug, Clone, Copy)]
struct ReviewDelegationGateRule {
    required_mask: u8,
    evaluate: bool,
}

/// Typed cold policy slot for `S5ReviewTierPlan`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct S5ReviewTierPlanPolicyTable;

fn plan_review_tier_step(
    _policy: &S5ReviewTierPlanPolicyTable,
    req: ReviewTierPlanRequest,
) -> Result<(ReviewTierPlanRequest, ReviewTier), String> {
    let rule = appsdk_table_engine::find_rule(REVIEW_TIER_MODE_TABLE, |r| r.mode == req.mode)
        .map_err(str::to_string)?
        .ok_or_else(|| "REVIEW_TIER_MODE_TABLE missing mode".to_string())?;
    let tier = mux::mux2_lazy(
        cmp::eq(rule.route, ReviewTierModeRoute::EvaluateFacts),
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
                        cmp::eq(rule.route, ReviewTierModeRoute::RemoteReceipt),
                        ReviewTier::L2MandatoryFull,
                    ),
                    (
                        cmp::eq(rule.route, ReviewTierModeRoute::Precomputed),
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
    let evaluate = appsdk_table_engine::find_rule(REVIEW_DELEGATION_GATE_TABLE, |r| {
        mask & r.required_mask == r.required_mask
    })
    .map_err(str::to_string)?
    .is_some_and(|r| r.evaluate);
    Ok(ReviewTierPlanDecision {
        tier,
        evaluate_delegated_children: evaluate,
    })
}

/// Compile-time wired review-tier + delegation gate chip (`S5ReviewTierPlan`).
#[compile_chips(typed)]
pub fn s5_review_tier_plan() -> impl CompositeChip<S5ReviewTierPlanPolicyTable, ReviewTierPlanRequest, ReviewTierPlanDecision> {
    StaticChain::bind_chips(
        "S5ReviewTierPlan",
        "review_tier_plan_request",
        "review_tier_plan_decision",
        [
            Chip::new(
                "PlanReviewTier",
                "review_tier_plan_request",
                "planned_review_tier",
                Effect::Pure,
                plan_review_tier_step,
            ),
            Chip::new(
                "EvaluateReviewDelegationGate",
                "planned_review_tier",
                "review_tier_plan_decision",
                Effect::Pure,
                decide_review_delegation_step,
            ),
        ],
    )
}
