use ha_operators::fsm::{
    design_session_allows_participant_update, enabled_design_operations,
    evaluate_design_round_transition, evaluate_design_transition, is_design_session_running,
    DesignOp, DesignRoundOp,
};
use ha_operators::subjects::s8_design_lifecycle::plan_design_continue;
use ha_types::{DesignRoundStatus, DesignSession, DesignSessionStatus};
use std::collections::BTreeMap;

fn session_with_status(status: DesignSessionStatus) -> DesignSession {
    DesignSession {
        design_id: "design-batch9".into(),
        project_id: "proj-batch9".into(),
        workspace_cwd: None,
        title: "Batch9 design".into(),
        goal: "table-owned design guards".into(),
        participants: Vec::new(),
        current_round: 1,
        round_budget: 2,
        status,
        active_ticket_holder_id: None,
        active_task_id: None,
        doc_path: None,
        seed_docs: Vec::new(),
        status_message: None,
        rounds: Vec::new(),
        human_messages: Vec::new(),
        final_design_markdown: None,
        final_design_path: None,
        delivered_ticket_id: None,
        delivered_bug_id: None,
        delivered_bug_kind: None,
        participant_conversations: BTreeMap::new(),
        created_at: "2026-12-22T00:00:00Z".into(),
        updated_at: "2026-12-22T00:00:00Z".into(),
    }
}

#[test]
fn batch9_design_guard_predicates_and_continue_policy_are_table_derived() {
    for status in [
        DesignSessionStatus::Ready,
        DesignSessionStatus::Running,
        DesignSessionStatus::PausedForHuman,
        DesignSessionStatus::Approved,
        DesignSessionStatus::Failed,
        DesignSessionStatus::Stopped,
    ] {
        assert_eq!(
            is_design_session_running(status),
            matches!(status, DesignSessionStatus::Running),
            "running predicate mismatch for {status:?}"
        );
        assert_eq!(
            design_session_allows_participant_update(status),
            !matches!(status, DesignSessionStatus::Running),
            "participant update predicate mismatch for {status:?}"
        );
        let plan = plan_design_continue(&session_with_status(status), Some(3));
        assert_eq!(
            plan.should_apply_transition,
            !matches!(status, DesignSessionStatus::Running),
            "continue policy mismatch for {status:?}"
        );
    }
}

#[test]
fn batch9_design_deny_reasons_are_keyed_by_operation_not_enum_position() {
    let running_ops = enabled_design_operations(DesignSessionStatus::Running, true);
    let reason_for = |op: DesignOp| {
        running_ops
            .iter()
            .find(|row| row.op == op)
            .and_then(|row| row.reason.as_deref())
    };
    assert!(reason_for(DesignOp::Start).unwrap().contains("仅就绪"));
    assert!(reason_for(DesignOp::Delete).unwrap().contains("请先停止"));
    assert!(reason_for(DesignOp::Pause).is_none());

    let ready_ops = enabled_design_operations(DesignSessionStatus::Ready, false);
    let approve_reason = ready_ops
        .iter()
        .find(|row| row.op == DesignOp::Approve)
        .and_then(|row| row.reason.as_deref())
        .unwrap_or_default();
    assert!(approve_reason.contains("草稿"));

    assert_eq!(
        evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Start, false)
            .unwrap_err(),
        "仅就绪（ready）态可启动设计会审"
    );
    assert_eq!(
        evaluate_design_round_transition(DesignRoundStatus::Completed, DesignRoundOp::BeginReview)
            .unwrap_err(),
        "仅主笔撰写态可进入评审阶段"
    );
    assert_eq!(
        evaluate_design_round_transition(DesignRoundStatus::Completed, DesignRoundOp::Fail)
            .unwrap_err(),
        "本轮已处于终态"
    );
}