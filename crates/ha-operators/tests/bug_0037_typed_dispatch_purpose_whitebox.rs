use ha_operators::subjects::s8_memory_approval_plan::plan_complete_memory_independent_review_pure;
use ha_types::{DispatchPurpose, DispatchPurposeKind, MemoryReviewTrigger, TaskSnapshot};
use serde_json::json;

#[test]
fn typed_memory_review_round_trips() {
    let purpose = DispatchPurpose {
        kind: DispatchPurposeKind::MemoryReview,
        source_task_id: None,
        target_id: Some("mem-1".into()),
        scope_ids: vec![],
        memory_review_trigger: Some(MemoryReviewTrigger::Auto),
        reconcile_scope: None,
    };
    let encoded = serde_json::to_value(&purpose).unwrap();
    assert_eq!(encoded["memoryReviewTrigger"], "auto");
    let decoded: DispatchPurpose = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, purpose);
    assert!(!decoded.target_id.as_deref().unwrap().contains(':'));
}

#[test]
fn typed_memory_review_target_id_has_no_colon_and_planner_reads_typed_field() {
    let purpose = DispatchPurpose {
        kind: DispatchPurposeKind::MemoryReview,
        source_task_id: None,
        target_id: Some("mem-1".into()),
        scope_ids: vec![],
        memory_review_trigger: Some(MemoryReviewTrigger::Manual),
        reconcile_scope: None,
    };
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-typed",
        "title": "Typed review",
        "directive": "Review memory proposal",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z",
        "dispatchPurpose": purpose,
    })).unwrap();
    let plan = plan_complete_memory_independent_review_pure(
        &snap, "succeeded", "VERDICT: APPROVE\nHigh-value invariant",
    ).unwrap();
    assert_eq!(plan.memory_id, "mem-1");
    assert_eq!(plan.should_auto_reject, false);
}

#[test]
fn legacy_memory_review_preserves_auto_and_manual_verdicts() {
    for (target_id, expected) in [("mem-1:auto", true), ("mem-1:manual", false)] {
        let purpose: DispatchPurpose = serde_json::from_value(json!({
            "kind": "memory_review", "targetId": target_id,
        })).unwrap();
        assert_eq!(purpose.memory_review_trigger, None);
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-review",
            "title": "Review",
            "directive": "Review memory proposal",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-21T00:00:00Z",
            "updatedAt": "2026-12-21T00:00:00Z",
            "dispatchPurpose": purpose,
        })).unwrap();
        let plan = plan_complete_memory_independent_review_pure(
            &snap, "succeeded", "VERDICT: REJECT\nDuplicate proposal",
        ).unwrap();
        assert_eq!(plan.memory_id, "mem-1");
        assert_eq!(plan.should_auto_reject, expected);
    }
}
