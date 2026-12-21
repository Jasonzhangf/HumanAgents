use ha_operators::review_op::ReviewTier;
use ha_operators::subjects::s10_provider_routing::{
    evaluate_provider_congestion_gate, AdmittedProviderCongestionGate, ProviderCongestionGateRequest,
};
use ha_operators::retry_op::ProviderCongestionState;
use ha_operators::subjects::s4_execution::{
    s4_task_wakeup, TaskWakeupContext, TaskWakeupRequest,
};
use ha_operators::subjects::s5_turn_verification::{
    s5_review_tier_plan, ReviewTierDelegationFacts, ReviewTierPlanMode, ReviewTierPlanRequest,
    S5ReviewTierPlanPolicyTable,
};
use ha_operators::subjects::s7_boot_recovery_plan::{
    s7_boot_recovery_plan, BootRecoveryContext, BootRecoveryPlanRequest,
};
use ha_types::{TaskSnapshot, TaskWakeupRoute};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashSet;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2d_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s10_provider_routing/congestion.rs",
        "src/subjects/s4_execution/wakeup.rs",
        "src/subjects/s5_turn_verification/review_tier.rs",
        "src/subjects/s7_boot_recovery_plan.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2d_congestion_gate_preserves_cooldown_slot_and_admit_semantics() {
    let req = |cooldown_until_ms, max_inflight_cap, inflight| ProviderCongestionGateRequest {
        congestion: ProviderCongestionState {
            level: 1,
            recovery_success_streak: 0,
            cooldown_until_ms,
            max_inflight_cap,
        },
        inflight,
        now_ms: 2_000,
        stagger_ms: 300,
    };
    assert_eq!(
        evaluate_provider_congestion_gate(req(5_000, 1, 1)),
        Ok(AdmittedProviderCongestionGate::WaitCooldown { wait_ms: 3_300 })
    );
    assert_eq!(
        evaluate_provider_congestion_gate(req(1_000, 1, 1)),
        Ok(AdmittedProviderCongestionGate::WaitInflightSlot)
    );
    assert_eq!(
        evaluate_provider_congestion_gate(req(1_000, 0, 5)),
        Ok(AdmittedProviderCongestionGate::Admit)
    );
}

#[test]
fn z2d_wakeup_review_tier_and_boot_recovery_preserve_routes() {
    let closed: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "t1",
        "title": "x",
        "directive": "y",
        "creatorId": "global:ceo",
        "currentOwner": "global:implicit",
        "agentKey": "global:implicit",
        "ownerEpoch": 1,
        "stage": "executing",
        "status": "succeeded",
        "createdAt": "2026-12-09T00:00:00Z",
        "updatedAt": "2026-12-09T00:00:00Z"
    }))
    .unwrap();
    let wake = s4_task_wakeup()
        .run(
            &TaskWakeupContext {
                snapshot: Some(&closed),
                is_active: false,
                already_persisted_in_input: false,
                delivery_event_id: None,
            },
            TaskWakeupRequest {
                task_id: "t1",
                reopen_reason: "wakeup",
                progress_note: None,
                source: "comm_send",
            },
        )
        .unwrap();
    assert_eq!(wake.route, TaskWakeupRoute::ReopenAndEnqueue);

    let base = ReviewTierPlanRequest {
        mode: ReviewTierPlanMode::TicketDefault,
        has_recorded_paths: false,
        touches_high_risk_surface: false,
        is_docs_or_config_only: false,
        changed_file_count_le_3: true,
        has_mechanical_verification: false,
        precomputed_tier: ReviewTier::L2MandatoryFull,
        delegation: ReviewTierDelegationFacts::default(),
    };
    let default_tier = s5_review_tier_plan()
        .run(&S5ReviewTierPlanPolicyTable, base)
        .unwrap();
    assert_eq!(default_tier.tier, ReviewTier::L1ConsolidatedRoot);
    let remote = s5_review_tier_plan()
        .run(
            &S5ReviewTierPlanPolicyTable,
            ReviewTierPlanRequest { mode: ReviewTierPlanMode::RemoteReceipt, ..base },
        )
        .unwrap();
    assert_eq!(remote.tier, ReviewTier::L2MandatoryFull);

    let empty = HashSet::new();
    let ctx = BootRecoveryContext {
        tasks: &[],
        tickets: &[],
        shared_main_with_unfinished_turn: &empty,
        pending_timer_task_ids: &empty,
        paused_projects: &empty,
        paused_agents: &empty,
        paused_task_ids: &empty,
    };
    let disabled = s7_boot_recovery_plan()
        .run(&ctx, BootRecoveryPlanRequest { recovery_enabled: false })
        .unwrap();
    assert!(disabled.0.is_none());
    let enabled = s7_boot_recovery_plan()
        .run(&ctx, BootRecoveryPlanRequest { recovery_enabled: true })
        .unwrap();
    assert!(enabled.0.is_some());
}