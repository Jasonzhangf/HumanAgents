use super::*;

#[test]
fn s5_review_tier_plan_delegation_gate_requires_direct_eng_children() {
    let base_req = |has_direct_eng_children: bool| ReviewTierPlanRequest {
        mode: ReviewTierPlanMode::TicketDefault,
        has_recorded_paths: false,
        touches_high_risk_surface: false,
        is_docs_or_config_only: false,
        changed_file_count_le_3: true,
        has_mechanical_verification: false,
        precomputed_tier: ReviewTier::L1ConsolidatedRoot,
        delegation: ReviewTierDelegationFacts {
            scope_exempt: false,
            has_live_children_or_delegations: false,
            pending_edits: false,
            has_own_edits: false,
            has_receipts: false,
            has_direct_eng_children,
        },
    };
    let without_children = s5_review_tier_plan()
        .run(&S5ReviewTierPlanPolicyTable, base_req(false))
        .expect("plan without children");
    assert!(
        !without_children.evaluate_delegated_children,
        "tasks without direct engineering children must NOT evaluate delegated children"
    );
    let with_children = s5_review_tier_plan()
        .run(&S5ReviewTierPlanPolicyTable, base_req(true))
        .expect("plan with children");
    assert!(
        with_children.evaluate_delegated_children,
        "tasks with direct engineering children and no own edits/receipts must evaluate delegated children"
    );
}
