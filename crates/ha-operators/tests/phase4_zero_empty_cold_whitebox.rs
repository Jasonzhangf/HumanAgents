use ha_operators::review_op::ReviewTier;
use ha_operators::subjects::s5_turn_settlement::{
    s5_pi_rpc_turn_settlement, PiRpcTurnSettlementRequest, S5PiRpcTurnSettlementPolicyTable,
};
use ha_operators::subjects::s5_turn_verification::{
    s5_review_tier_plan, ReviewTierDelegationFacts, ReviewTierPlanMode, ReviewTierPlanRequest,
    S5ReviewTierPlanPolicyTable,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_phase4_zero_empty_cold_circuits_policy_tables() {
    let pi_action = s5_pi_rpc_turn_settlement()
        .run(
            &S5PiRpcTurnSettlementPolicyTable,
            PiRpcTurnSettlementRequest::State {
                committed: true,
                has_controller_abort_reason: false,
                process_failed_exit: false,
                diff_ok: true,
                saw_settled: true,
                has_last_text: true,
                has_streamed_text: true,
            },
        )
        .expect("pi rpc settlement with typed cold policy");
    let _ = format!("{pi_action:?}");

    let tier = s5_review_tier_plan()
        .run(
            &S5ReviewTierPlanPolicyTable,
            ReviewTierPlanRequest {
                mode: ReviewTierPlanMode::TicketDefault,
                has_recorded_paths: false,
                touches_high_risk_surface: false,
                is_docs_or_config_only: false,
                changed_file_count_le_3: true,
                has_mechanical_verification: false,
                precomputed_tier: ReviewTier::L1ConsolidatedRoot,
                delegation: ReviewTierDelegationFacts::default(),
            },
        )
        .expect("review tier plan with typed cold policy");
    let _ = format!("{tier:?}");
}
