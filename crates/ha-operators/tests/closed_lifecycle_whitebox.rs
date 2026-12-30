use ha_operators::fsm::{evaluate_task_transition, TaskOp, TaskOpContext};
use ha_operators::subjects::s5_close_turn_execution_plan::{
    s5_turn_end_post_commit_plan, TurnEndPostCommitContext, TurnEndPostCommitRequest,
    TurnEndPostCommitRoute, TurnEndUserDeliveryMode,
};
use ha_operators::subjects::s5_terminal_review_plan::{
    collect_live_delegated_peer_ids_pure, s5_cascade_close_children_plan, CascadeCloseContext,
    CascadeCloseRequest,
};
use ha_operators::task_ops::task_close_at_snapshot_op;
use ha_types::{
    AdmittedCloseTurn, CloseTurnEffectKind, CloseTurnHybridHandoffAction, CloseTurnMode,
    ConsoleAgentRole, DeliveryOutcome, JournalEntry, JournalSink, KernelError,
    TaskExecutionRef, TaskSnapshot, TaskSnapshotBuilder, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct PanicSink;

impl JournalSink for PanicSink {
    fn journal_path(&self, task_id: &str) -> PathBuf {
        PathBuf::from(format!("{task_id}.jsonl"))
    }
    fn append(
        &self,
        _path: &Path,
        kind: &str,
        _data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        panic!("unexpected journal append for {kind}");
    }
    fn rebuild_task_snapshot(&self, _task_id: &str) -> Option<TaskSnapshot> {
        None
    }
    fn cas_task_transition_box(
        &self,
        task_id: &str,
        _expected_epoch: u64,
        kind: &str,
        _build_data: TaskSnapshotBuilder<'_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
        panic!("task_close_at_snapshot_op bypassed TASK_TRANSITIONS and attempted CAS {kind} on {task_id}");
    }
}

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
fn turn_end_idle_never_routes_to_commit_admitted_close_or_conclusion_card() {
    let committed = mk_task("task-exp", "proj-a:explicit", "user", "main", TaskStatus::Succeeded);
    let admitted = mk_admitted_idle("task-exp");
    let ctx = TurnEndPostCommitContext {
        task_id: "task-exp",
        snap_project_id: Some("proj-a"),
        committed: &committed,
        admitted: &admitted,
    };

    for (check_board, expected_route) in [
        (false, TurnEndPostCommitRoute::PassiveAckOnly),
        (
            true,
            TurnEndPostCommitRoute::BoardLostWakeupStandby {
                waiting_children: false,
            },
        ),
    ] {
        let plan = s5_turn_end_post_commit_plan()
            .run(
                &ctx,
                TurnEndPostCommitRequest {
                    effect: CloseTurnEffectKind::Idle,
                    check_board_lost_wakeup: check_board,
                    post_review_ok_board_message: false,
                    emit_user_chat: true,
                    has_inflight_delegations: false,
                    is_user_facing_interactive_role: true,
                },
            )
            .expect("post commit plan");
        assert!(
            plan.fold_context_on_standby,
            "interactive Idle turn.end must fold context on standby"
        );
        assert_eq!(
            plan.user_delivery_mode,
            TurnEndUserDeliveryMode::PlainStandbyNote,
            "Idle turn.end (check_board={check_board}) must NOT emit StructuredConclusionCard"
        );
        assert_eq!(
            plan.route, expected_route,
            "Idle turn.end (check_board={check_board}) must NOT upgrade to CommitAdmittedClose"
        );
    }

    let mut close_admitted = mk_admitted_idle("task-exp");
    close_admitted.effect = CloseTurnEffectKind::Close;
    let close_ctx = TurnEndPostCommitContext {
        task_id: "task-exp",
        snap_project_id: Some("proj-a"),
        committed: &committed,
        admitted: &close_admitted,
    };
    let close_plan = s5_turn_end_post_commit_plan()
        .run(
            &close_ctx,
            TurnEndPostCommitRequest {
                effect: CloseTurnEffectKind::Close,
                check_board_lost_wakeup: false,
                post_review_ok_board_message: false,
                emit_user_chat: true,
                has_inflight_delegations: false,
                is_user_facing_interactive_role: true,
            },
        )
        .expect("close post commit plan");
    assert!(
        !close_plan.fold_context_on_standby,
        "Close turn.end must NOT fold context as standby"
    );
    assert_eq!(close_plan.route, TurnEndPostCommitRoute::CommitAdmittedClose);
    assert_eq!(
        close_plan.user_delivery_mode,
        TurnEndUserDeliveryMode::StructuredConclusionCard
    );
}

#[test]
fn task_guards_deny_user_facing_close_when_live_subtasks_exist() {
    let snap = mk_task("task-root", "proj-a:explicit", "user", "main", TaskStatus::Running);
    for role in [
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::TechMaster,
    ] {
        let err = evaluate_task_transition(
            &snap,
            TaskOp::Close,
            &TaskOpContext {
                caller_role: Some(role),
                has_live_subtasks: true,
                ..Default::default()
            },
        )
        .expect_err("user-facing role must NOT bypass live-subtasks close guard");
        assert!(
            err.contains("仍有运行中的子任务尚未收口"),
            "unexpected error for {role:?}: {err}"
        );
    }
}

#[test]
fn collect_live_delegated_peer_ids_isolates_by_session_for_any_top_level_user_facing_session() {
    let main_sess = mk_task("task-exp-main", "proj-a:explicit", "user", "main", TaskStatus::Running);
    let side_sess = mk_task("task-exp-side", "proj-a:explicit", "user", "side-1", TaskStatus::Running);
    let mut main_peer_by_creator = mk_task("task-lead-main-c", "proj-a:implicit", "proj-a:explicit", "main", TaskStatus::Running);
    main_peer_by_creator.manager_id = None;
    let mut side_peer_by_manager = mk_task("task-lead-side-m", "proj-a:implicit", "other-origin", "side-1", TaskStatus::Waiting);
    side_peer_by_manager.manager_id = Some("proj-a:explicit".to_string());
    let mut other_sess_peer = mk_task("task-lead-other", "proj-a:implicit", "proj-a:explicit", "side-2", TaskStatus::Running);
    other_sess_peer.manager_id = Some("proj-a:explicit".to_string());

    let mut tasks = HashMap::new();
    for t in [
        &main_sess,
        &side_sess,
        &main_peer_by_creator,
        &side_peer_by_manager,
        &other_sess_peer,
    ] {
        tasks.insert(t.task_id.clone(), Arc::new(t.clone()));
    }
    let active = HashSet::new();
    let queue = VecDeque::new();

    let main_peers = collect_live_delegated_peer_ids_pure(&tasks, &active, &queue, &main_sess, true);
    assert_eq!(main_peers, vec!["task-lead-main-c".to_string()]);

    let side_peers = collect_live_delegated_peer_ids_pure(&tasks, &active, &queue, &side_sess, false);
    assert_eq!(side_peers, vec!["task-lead-side-m".to_string()]);
}

#[test]
fn task_close_at_snapshot_op_enforces_task_transitions_fsm() {
    let sink = PanicSink;
    let mut archived = mk_task("task-arch", "proj-a:explicit", "user", "main", TaskStatus::Stopped);
    archived.archived = true;
    assert!(
        task_close_at_snapshot_op(&sink, &archived, "admin", &[], "succeeded", Some("x"), None)
            .is_err(),
        "admin must not close an Archived task bypassing TASK_TRANSITIONS"
    );

    let mut closed = mk_task("task-closed", "proj-a:explicit", "user", "main", TaskStatus::Succeeded);
    closed.stage = Some(TaskStage::Closed);
    assert!(
        task_close_at_snapshot_op(&sink, &closed, "admin", &[], "stopped", Some("x"), None)
            .is_err(),
        "admin must not re-close an already ClosedSucceeded task bypassing TASK_TRANSITIONS"
    );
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
