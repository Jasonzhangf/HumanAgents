use ha_operators::status_projection_op::{
    resolve_waiting_semantic_stage, WaitingSemanticFacts, WAITING_SEMANTIC_STAGE_TABLE,
};
use ha_operators::subjects::s11_runtime_projection_plan::resolve_projected_task_semantic_stage;
use ha_types::{DeliveryOutcome, TaskSnapshot, TaskStatus};

fn sample_waiting_snapshot(delivery_outcome: Option<DeliveryOutcome>) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "t-wait-wb",
        "title": "Waiting whitebox task",
        "directive": "verify wait reason projection",
        "ownerEpoch": 1,
        "status": "waiting",
        "createdAt": "2026-12-30T08:00:00Z",
        "updatedAt": "2026-12-30T08:05:00Z"
    }))
    .expect("snapshot json");
    snap.delivery_outcome = delivery_outcome;
    snap
}

#[test]
fn waiting_semantic_stage_table_covers_delegated_peer_and_outgoing_ticket() {
    let stages: Vec<&str> = WAITING_SEMANTIC_STAGE_TABLE
        .iter()
        .map(|row| row.semantic_stage_zh)
        .collect();
    assert!(
        stages.contains(&"等待后台编排"),
        "WAITING_SEMANTIC_STAGE_TABLE must map live delegated peers to 等待后台编排, got {stages:?}"
    );
    assert!(
        stages.contains(&"等待跨项目工单"),
        "WAITING_SEMANTIC_STAGE_TABLE must map live outgoing tickets to 等待跨项目工单, got {stages:?}"
    );
}

#[test]
fn waiting_task_with_zero_structural_wait_sources_reports_dead_wait_anomaly() {
    let snap = sample_waiting_snapshot(None);
    let stage = resolve_projected_task_semantic_stage(&snap, false, 0, false, false);
    assert_eq!(
        stage, "空等异常（无等待目标）",
        "Waiting task with zero wait sources must explicitly report 空等异常（无等待目标）"
    );

    let fallback = resolve_waiting_semantic_stage(WaitingSemanticFacts {
        status: Some(TaskStatus::Waiting),
        ..Default::default()
    });
    assert_eq!(fallback, None);
}

#[test]
fn executed_pending_review_alone_is_not_awaits_review() {
    use ha_operators::project_center_op::task_awaits_review;
    use ha_types::TaskStage;

    let snap = sample_waiting_snapshot(Some(DeliveryOutcome::ExecutedPendingReview));
    assert!(
        !task_awaits_review(&snap, false),
        "executed_pending_review without a live reviewer or ReadyForReview must not be labeled 等待审查"
    );
    assert!(
        task_awaits_review(&snap, true),
        "a live reviewer child must still count as awaiting review"
    );

    let mut ready = snap.clone();
    ready.stage = Some(TaskStage::ReadyForReview);
    assert!(task_awaits_review(&ready, false));

    let mut ready_status = snap.clone();
    ready_status.status = TaskStatus::ReadyForReview;
    assert!(task_awaits_review(&ready_status, false));
}
