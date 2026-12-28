use ha_types::task_projection_core::{derive_task_actions, UiTaskAction};
use ha_types::{ApprovalKind, PendingApproval, PendingAsk, TaskSnapshot, TaskStatus};

fn base_snapshot(status: TaskStatus) -> TaskSnapshot {
    let status_val = serde_json::to_value(status).unwrap();
    serde_json::from_value(serde_json::json!({
        "taskId": "t-err-actions",
        "title": "Error Actions Test",
        "directive": "run",
        "agentKey": "proj:explicit",
        "ownerEpoch": 1,
        "status": status_val,
        "createdAt": "2026-12-28T00:00:00Z",
        "updatedAt": "2026-12-28T00:00:00Z"
    }))
    .expect("minimal TaskSnapshot json must deserialize")
}

fn sample_approval() -> PendingApproval {
    PendingApproval {
        approval_id: "appr-1".into(),
        kind: ApprovalKind::Permission,
        reason: "need permission".into(),
        requested_by: "proj:explicit".into(),
        origin_initiator: "user".into(),
        current_approver: "user".into(),
        escalation_chain: Vec::new(),
        requires_human: true,
        blocked_capability: None,
        created_at: "2026-12-28T00:00:00Z".into(),
    }
}

fn sample_ask() -> PendingAsk {
    PendingAsk {
        question: "proceed?".into(),
        options: Vec::new(),
        asked_by: Some("proj:explicit".into()),
        multi_select: false,
    }
}

#[test]
fn derive_task_actions_resume_on_stopped_and_failed() {
    assert!(derive_task_actions(&base_snapshot(TaskStatus::Stopped))
        .contains(&UiTaskAction::ResumeTask));
    assert!(derive_task_actions(&base_snapshot(TaskStatus::Failed))
        .contains(&UiTaskAction::ResumeTask));
}

#[test]
fn derive_task_actions_resume_on_orphaned_blocked_and_waiting_only() {
    // Unowned/broken block -> ResumeTask available
    let orphaned_block = base_snapshot(TaskStatus::Blocked);
    assert!(derive_task_actions(&orphaned_block).contains(&UiTaskAction::ResumeTask));

    // Active approval block -> ResolveApproval shown, ResumeTask hidden
    let mut approved_block = base_snapshot(TaskStatus::Blocked);
    approved_block.pending_approval = Some(sample_approval());
    let blocked_acts = derive_task_actions(&approved_block);
    assert!(blocked_acts.contains(&UiTaskAction::ResolveApproval));
    assert!(!blocked_acts.contains(&UiTaskAction::ResumeTask));

    // Orphaned wait (no approval, ask, or waiting_question) -> ResumeTask available
    let orphaned_wait = base_snapshot(TaskStatus::Waiting);
    assert!(derive_task_actions(&orphaned_wait).contains(&UiTaskAction::ResumeTask));

    // Wait with pending_approval -> no ResumeTask
    let mut wait_approval = base_snapshot(TaskStatus::Waiting);
    wait_approval.pending_approval = Some(sample_approval());
    assert!(!derive_task_actions(&wait_approval).contains(&UiTaskAction::ResumeTask));

    // Wait with pending_ask -> no ResumeTask
    let mut wait_ask = base_snapshot(TaskStatus::Waiting);
    wait_ask.pending_ask = Some(sample_ask());
    assert!(!derive_task_actions(&wait_ask).contains(&UiTaskAction::ResumeTask));

    // Wait with waiting_question -> no ResumeTask
    let mut wait_question = base_snapshot(TaskStatus::Waiting);
    wait_question.waiting_question = Some("等待用户确认方案".into());
    assert!(!derive_task_actions(&wait_question).contains(&UiTaskAction::ResumeTask));
}

#[test]
fn derive_task_actions_no_resume_on_running_succeeded_or_archived() {
    assert!(!derive_task_actions(&base_snapshot(TaskStatus::Running))
        .contains(&UiTaskAction::ResumeTask));
    assert!(!derive_task_actions(&base_snapshot(TaskStatus::Succeeded))
        .contains(&UiTaskAction::ResumeTask));

    for status in [TaskStatus::Stopped, TaskStatus::Failed, TaskStatus::Blocked, TaskStatus::Waiting] {
        let mut archived = base_snapshot(status);
        archived.archived = true;
        assert!(
            !derive_task_actions(&archived).contains(&UiTaskAction::ResumeTask),
            "archived task in status {status:?} must not show ResumeTask"
        );
    }
}
