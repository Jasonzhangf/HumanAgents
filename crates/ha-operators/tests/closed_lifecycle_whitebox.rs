use ha_operators::subjects::s5_close_turn_execution_plan::{
    s5_turn_end_post_commit_plan, TurnEndPostCommitContext, TurnEndPostCommitRequest,
    TurnEndPostCommitRoute, TurnEndUserDeliveryMode,
};
use ha_operators::subjects::s5_terminal_review_plan::{
    s5_cascade_close_children_plan, CascadeCloseContext, CascadeCloseRequest,
};
use ha_types::{
    AdmittedCloseTurn, CloseTurnEffectKind, CloseTurnHybridHandoffAction, CloseTurnMode,
    DeliveryOutcome, TaskExecutionRef, TaskSnapshot, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

fn mk_task(id: &str, agent_key: &str, creator: &str, session_id: &str, status: TaskStatus) -> TaskSnapshot {
    let mut s: TaskSnapshot = serde_json::from_value(json!({
        "taskId": id,
        "title": id,
        "directive": "test",
        "ownerEpoch": 1,
        "status": status,
        "createdAt": "2026-12-28T00:00:00Z",
        "updatedAt": "2026-12-28T00:01:00Z"
    }))
    .expect("deserialize minimal TaskSnapshot");
    s.project_id = Some("proj-a".to_string());
    s.agent_key = Some(agent_key.to_string());
    s.creator_id = Some(creator.to_string());
    s.manager_id = Some(creator.to_string());
    s.session_id = Some(session_id.to_string());
    s
}

fn mk_admitted_idle(task_id: &str) -> AdmittedCloseTurn {
    AdmittedCloseTurn {
        mode: CloseTurnMode::TurnEnd,
        task: TaskExecutionRef::new(task_id, None).expect("task ref"),
        closing_self: true,
        effect: CloseTurnEffectKind::Idle,
        outcome: "succeeded".to_string(),
        ui_conclusion_outcome: "succeeded".to_string(),
        summary: "done".to_string(),
        user_summary: "All requested work completed.".to_string(),
        explicit_user_summary_provided: true,
        effective_user_delivery: "All requested work completed.".to_string(),
        stop_reason: None,
        next_step: None,
        parsed_delivery_outcome: Some(DeliveryOutcome::InvestigatedOnly),
        effective_delivery_outcome: Some(DeliveryOutcome::InvestigatedOnly),
        close_roles: Vec::new(),
        turn_end_task_status: Some(TaskStatus::Succeeded),
        review_breaker_escalated: false,
        explicit_verdict: None,
        verified_review_report_path: None,
        reviewed_delivery_version: None,
        verified_review_receipt_id: None,
        wait_since_board_seq: None,
        wake_on_board: None,
        hybrid_handoff: CloseTurnHybridHandoffAction::NotApplicable,
        auto_project_name: None,
        emit_user_chat: true,
        update_in_memory_task: true,
        retain_from_queue: true,
        check_board_lost_wakeup: false,
        post_review_ok_board_message: false,
    }
}

#[test]
fn turn_end_conclusion_card_routes_to_commit_admitted_close() {
    let committed = mk_task("task-exp", "proj-a:explicit", "user", "main", TaskStatus::Succeeded);
    let admitted = mk_admitted_idle("task-exp");
    let ctx = TurnEndPostCommitContext {
        task_id: "task-exp",
        snap_project_id: Some("proj-a"),
        committed: &committed,
        admitted: &admitted,
    };

    for check_board in [false, true] {
        let plan = s5_turn_end_post_commit_plan()
            .run(
                &ctx,
                TurnEndPostCommitRequest {
                    effect: CloseTurnEffectKind::Idle,
                    check_board_lost_wakeup: check_board,
                    post_review_ok_board_message: false,
                    emit_user_chat: true,
                    has_inflight_delegations: false,
                },
            )
            .expect("post commit plan");
        assert_eq!(
            plan.user_delivery_mode,
            TurnEndUserDeliveryMode::StructuredConclusionCard
        );
        assert_eq!(
            plan.route,
            TurnEndPostCommitRoute::CommitAdmittedClose,
            "StructuredConclusionCard (check_board={check_board}) must close the task instead of leaving stage=executing"
        );
    }
}

#[test]
fn cascade_close_plan_isolates_detached_peers_by_session() {
    let parent = mk_task("task-exp", "proj-a:explicit", "user", "main", TaskStatus::Succeeded);
    let same_session_imp = mk_task(
        "task-imp-main",
        "proj-a:implicit",
        "proj-a:explicit",
        "main",
        TaskStatus::ReadyForReview,
    );
    let other_session_imp = mk_task(
        "task-imp-side",
        "proj-a:implicit",
        "proj-a:explicit",
        "sess-side",
        TaskStatus::ReadyForReview,
    );
    let mut tasks = HashMap::new();
    tasks.insert(parent.task_id.clone(), Arc::new(parent));
    tasks.insert(same_session_imp.task_id.clone(), Arc::new(same_session_imp));
    tasks.insert(other_session_imp.task_id.clone(), Arc::new(other_session_imp));

    let ctx = CascadeCloseContext {
        parent_task_id: "task-exp",
        parent_outcome: "succeeded",
        tasks: &tasks,
        active: &HashSet::new(),
        queue: &VecDeque::new(),
    };
    let plan = s5_cascade_close_children_plan()
        .run(&ctx, CascadeCloseRequest { parent_outcome_succeeded: true })
        .expect("cascade plan");
    let ids: Vec<&str> = plan.directives.iter().map(|d| d.child_task_id.as_str()).collect();
    assert!(ids.contains(&"task-imp-main"), "must include same-session detached implicit peer, got {ids:?}");
    assert!(
        !ids.contains(&"task-imp-side"),
        "must NOT close detached implicit peer belonging to a different side session, got {ids:?}"
    );
}
