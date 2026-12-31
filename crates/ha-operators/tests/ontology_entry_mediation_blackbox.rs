use ha_operators::subjects::s4_execution::s4_task_close_turn;
use ha_types::{
    CloseStopReason, CloseTurnContext, CloseTurnMode, CloseTurnRequest, CloseTurnRequestBody,
    ProjectScopeId, TaskSnapshot, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn mk_top_level_task(id: &str, holder: &str) -> TaskSnapshot {
    let mut s: TaskSnapshot = serde_json::from_value(json!({
        "taskId": id,
        "title": "wave1b close turn check",
        "directive": "test",
        "ownerEpoch": 1,
        "status": TaskStatus::Running,
        "createdAt": "2026-12-30T00:00:00Z",
        "updatedAt": "2026-12-30T00:01:00Z"
    }))
    .expect("deserialize minimal TaskSnapshot");
    s.project_id = Some("proj-1".to_string());
    s.agent_key = Some(holder.to_string());
    s.creator_id = Some("user".to_string());
    s.manager_id = Some(holder.to_string());
    s.current_owner = Some(holder.to_string());
    s.session_id = Some("session-1".to_string());
    s
}

#[test]
fn project_scope_id_json_boundary_rejects_blank_and_trims() {
    assert!(serde_json::from_str::<ProjectScopeId>(r#""""#).is_err());
    assert!(serde_json::from_str::<ProjectScopeId>(r#""\t\n  ""#).is_err());
    let id: ProjectScopeId = serde_json::from_str(r#""  proj-alpha ""#)
        .expect("valid padded ProjectScopeId JSON must deserialize");
    assert_eq!(id.as_str(), "proj-alpha");
    assert_eq!(
        serde_json::to_string(&id).expect("serialize ProjectScopeId"),
        r#""proj-alpha""#
    );
}

#[test]
fn s4_task_close_turn_resolves_close_stop_reason_wire_variants() {
    let cases = [
        ("completed", "succeeded", Some(CloseStopReason::Completed)),
        ("blocked", "stopped", Some(CloseStopReason::Blocked)),
        ("failed", "failed", Some(CloseStopReason::Failed)),
        ("cancelled", "stopped", Some(CloseStopReason::Cancelled)),
        ("  CANCELED  ", "stopped", Some(CloseStopReason::Cancelled)),
    ];

    for (raw_stop, outcome, expected) in cases {
        let holder = "proj-1:explicit";
        let task = mk_top_level_task("task-w1b", holder);
        let ctx = CloseTurnContext {
            target_task: Some(task),
            is_shared_main_session: true,
            target_belongs_to_holder_project: true,
            ..Default::default()
        };
        let req = CloseTurnRequest::new(CloseTurnRequestBody {
            mode: CloseTurnMode::TaskClose,
            target_task_id: "task-w1b",
            caller_task_id: "task-w1b",
            holder,
            outcome,
            raw_summary: Some("done"),
            user_reply: Some("done"),
            raw_stop_reason: Some(raw_stop),
            raw_next_step: None,
            raw_delivery_outcome: None,
            checkpoint_title: None,
            should_rollback: false,
            explicit_verdict: None,
            raw_report_path: None,
            wait_since_board_seq: None,
            raw_wake_on_board: None,
        });
        let res = s4_task_close_turn()
            .run(&ctx, req)
            .expect("chip evaluation must succeed");
        match res {
            Ok(admitted) => assert_eq!(
                admitted.stop_reason(), expected,
                "unexpected stop_reason for raw={raw_stop:?}"
            ),
            Err(err) => panic!("expected Ok for raw_stop_reason={raw_stop:?}, got {err}"),
        }
    }

    let holder = "proj-1:explicit";
    let task = mk_top_level_task("task-w1b-bad", holder);
    let ctx = CloseTurnContext {
        target_task: Some(task),
        is_shared_main_session: true,
        target_belongs_to_holder_project: true,
        ..Default::default()
    };
    let req = CloseTurnRequest::new(CloseTurnRequestBody {
        mode: CloseTurnMode::TaskClose,
        target_task_id: "task-w1b-bad",
        caller_task_id: "task-w1b-bad",
        holder,
        outcome: "stopped",
        raw_summary: Some("done"),
        user_reply: Some("done"),
        raw_stop_reason: Some("invalid_reason"),
        raw_next_step: None,
        raw_delivery_outcome: None,
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
    });
    let res = s4_task_close_turn()
        .run(&ctx, req)
        .expect("chip evaluation must succeed");
    assert!(res.is_err(), "invalid stop_reason must be rejected");
}
