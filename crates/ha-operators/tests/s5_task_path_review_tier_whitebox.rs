use ha_operators::review_op::ReviewTier;
use ha_operators::subjects::s5_turn_verification::{
    S5ReviewTierPlanPolicyTable, TaskPathReviewTierRequest, s5_task_path_review_tier_plan,
};
use ha_types::{SubagentRole, TaskSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashMap;

fn snapshot(task_id: &str) -> TaskSnapshot {
    serde_json::from_value(serde_json::json!({
        "taskId": task_id,
        "title": task_id,
        "directive": "test",
        "status": "running",
        "ownerEpoch": 1,
        "turnCount": 0,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z",
    }))
    .expect("task snapshot")
}

#[test]
fn whitebox_task_path_review_tier_uses_root_and_non_reviewer_children() {
    let root = snapshot("root");
    let mut child = snapshot("child");
    child.changed_files = vec!["docs/readme.md".into()];
    child.latest_verification = Some((true, "ok".into()));
    let mut map = HashMap::new();
    map.insert("root", vec![&child]);

    let out = s5_task_path_review_tier_plan()
        .run(
            &S5ReviewTierPlanPolicyTable,
            TaskPathReviewTierRequest {
                task: &root,
                children_by_parent: &map,
            },
        )
        .expect("task path review tier circuit");
    assert_eq!(out.tier, ReviewTier::L0MechanicalExempt);
}

#[test]
fn whitebox_task_path_review_tier_skips_reviewer_children_and_detects_high_risk() {
    let root = snapshot("root");
    let mut high_risk = snapshot("high");
    high_risk.changed_files = vec!["crates/ha-operators/src/subjects/s3_in_flight_ticket_ids.rs".into()];
    let mut map = HashMap::new();
    map.insert("root", vec![&high_risk]);

    let out = s5_task_path_review_tier_plan()
        .run(
            &S5ReviewTierPlanPolicyTable,
            TaskPathReviewTierRequest {
                task: &root,
                children_by_parent: &map,
            },
        )
        .expect("task path review tier circuit");
    assert_eq!(out.tier, ReviewTier::L2MandatoryFull);

    let mut reviewer = snapshot("reviewer");
    reviewer.subagent_role = Some(SubagentRole::Reviewer);
    reviewer.changed_files = vec!["crates/ha-store/src/lib.rs".into()];
    let mut map = HashMap::new();
    map.insert("root", vec![&reviewer]);
    let out = s5_task_path_review_tier_plan()
        .run(
            &S5ReviewTierPlanPolicyTable,
            TaskPathReviewTierRequest {
                task: &root,
                children_by_parent: &map,
            },
        )
        .expect("task path review tier circuit");
    assert_eq!(out.tier, ReviewTier::L1ConsolidatedRoot);
}
