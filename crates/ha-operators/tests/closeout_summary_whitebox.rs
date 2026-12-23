//! Whitebox tests for closeout summary parity (BUG-proj-787818a8-0147):
//! 1. Reopened same-epoch conclusion with distinct checkpoint IDs and body MUST emit.
//! 2. `turn.end` conclusion_body MUST prioritize explicit user-facing `userSummary` over internal `compressed.result`.
//! 3. `task.close` passed the caller's own `agentKey` as `taskId` MUST return an actionable error.
//! 4. `s5_cascade_close_children_plan` MUST include detached completed children for top-level `TechMaster`.
use std::sync::Arc;

use ha_operators::subjects::s11_runtime_projection_plan::plan_task_conclusion_chat_append;
use ha_operators::subjects::s4_execution::s4_task_close_turn;
use ha_operators::subjects::s5_close_turn_execution_plan::{
    s5_turn_end_post_commit_plan, TurnEndPostCommitContext, TurnEndPostCommitRequest,
    TurnEndUserDeliveryMode,
};
use ha_operators::subjects::s5_terminal_review_plan::{
    s5_cascade_close_children_plan, CascadeCloseContext, CascadeCloseRequest,
};
use ha_types::{
    AdmittedCloseTurn, CloseTurnContext, CloseTurnEffectKind, CloseTurnHybridHandoffAction,
    CloseTurnMode, CloseTurnRequest, CloseTurnRequestBody, DeliveryOutcome, JournalEntry,
    TaskConclusionMeta, TaskExecutionRef, TaskSnapshot, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

fn sample_task(id: &str, owner: &str, status: TaskStatus) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": id,
        "title": "Sample Task",
        "directive": "do work",
        "projectId": "proj-a",
        "agentKey": owner,
        "currentOwner": owner,
        "ownerEpoch": 1,
        "status": status,
        "lastBoardSeq": 12,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z",
    }))
    .expect("sample TaskSnapshot")
}

fn chat_entry(seq: u64, task_id: &str, ckpt_id: Option<&str>, epoch: Option<u64>, body: &str) -> JournalEntry {
    let mut data = BTreeMap::new();
    data.insert("role".into(), json!("assistant"));
    data.insert("taskId".into(), json!(task_id));
    data.insert("isTaskConclusion".into(), json!(true));
    data.insert("content".into(), json!(body));
    if let Some(c) = ckpt_id {
        data.insert("conclusionCheckpointId".into(), json!(c));
    }
    if let Some(ep) = epoch {
        data.insert("conclusionOwnerEpoch".into(), json!(ep));
    }
    JournalEntry {
        seq,
        ts: "2026-12-20T00:00:00Z".into(),
        kind: "chat.message".into(),
        data,
    }
}

#[test]
fn reopened_same_epoch_distinct_checkpoint_emits_while_duplicates_skip() {
    let history = vec![chat_entry(
        1,
        "task-tm-1",
        Some("ckpt-1"),
        Some(1),
        "第一轮总结",
    )];

    let distinct = TaskConclusionMeta {
        task_title: "TM Task".into(),
        task_outcome: "succeeded".into(),
        delivery_outcome: Some("verified_delivered".into()),
        conclusion_summary: Some("turn 2 summary".into()),
        delegated_steps: Vec::new(),
        checkpoint_id: Some("ckpt-2".into()),
        owner_epoch: Some(1),
    };
    let emitted = plan_task_conclusion_chat_append(
        "第二轮最终收口总结",
        "proj-a:tech_master",
        "task-tm-1",
        Some(&distinct),
        &history,
    );
    assert!(
        emitted.is_some(),
        "reopened same-epoch conclusion with distinct checkpoint_id and body must emit"
    );

    // Same checkpoint id must still skip.
    let same_ckpt = TaskConclusionMeta {
        checkpoint_id: Some("ckpt-1".into()),
        ..distinct.clone()
    };
    assert!(
        plan_task_conclusion_chat_append(
            "第二轮最终收口总结",
            "proj-a:tech_master",
            "task-tm-1",
            Some(&same_ckpt),
            &history,
        )
        .is_none(),
        "same checkpoint id must skip duplicate"
    );

    // Same trimmed body must still skip.
    assert!(
        plan_task_conclusion_chat_append(
            "第一轮总结",
            "proj-a:tech_master",
            "task-tm-1",
            Some(&distinct),
            &history,
        )
        .is_none(),
        "same trimmed body must skip duplicate"
    );

    // Uncheckpointed same-epoch duplicate must still skip.
    let no_ckpt = TaskConclusionMeta {
        checkpoint_id: None,
        ..distinct
    };
    assert!(
        plan_task_conclusion_chat_append(
            "无 checkpoint 新文案",
            "proj-a:tech_master",
            "task-tm-1",
            Some(&no_ckpt),
            &history,
        )
        .is_none(),
        "uncheckpointed same-epoch conclusion must skip duplicate"
    );
}

#[test]
fn turn_end_conclusion_body_prefers_explicit_user_summary_over_compressed_result() {
    let mut committed = sample_task("t-1", "proj-a:tech_master", TaskStatus::Succeeded);
    committed.checkpoint = Some(
        serde_json::from_value(json!({
            "checkpointId": "ckpt-1",
            "title": "Done",
            "summary": "internal short summary",
            "detail": "detail",
            "outcome": "succeeded",
            "turnCount": 1,
            "createdAt": "2026-12-20T00:00:00Z",
            "compressed": {
                "summary": "internal short summary",
                "result": "internal english result",
                "keyFacts": [],
                "artifacts": [],
                "fileChanges": []
            }
        }))
        .expect("sample CheckpointData"),
    );
    let admitted = AdmittedCloseTurn {
        mode: CloseTurnMode::TurnEnd,
        task: TaskExecutionRef::new("t-1", None).unwrap(),
        closing_self: true,
        effect: CloseTurnEffectKind::Idle,
        outcome: "succeeded".into(),
        ui_conclusion_outcome: "succeeded".into(),
        summary: "internal short summary".into(),
        user_summary: "用户可见最终总结".into(),
        explicit_user_summary_provided: true,
        effective_user_delivery: "用户可见最终总结".into(),
        stop_reason: None,
        next_step: None,
        parsed_delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
        effective_delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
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
        check_board_lost_wakeup: true,
        post_review_ok_board_message: false,
    };
    let post = s5_turn_end_post_commit_plan()
        .run(
            &TurnEndPostCommitContext {
                task_id: "t-1",
                snap_project_id: Some("proj-a"),
                committed: &committed,
                admitted: &admitted,
            },
            TurnEndPostCommitRequest {
                effect: CloseTurnEffectKind::Idle,
                check_board_lost_wakeup: true,
                post_review_ok_board_message: false,
                emit_user_chat: true,
                has_inflight_delegations: false,
            },
        )
        .expect("post commit plan");
    assert_eq!(
        post.user_delivery_mode,
        TurnEndUserDeliveryMode::StructuredConclusionCard
    );
    assert_eq!(
        post.conclusion_body.as_deref(),
        Some("用户可见最终总结"),
        "explicit userSummary must win over internal compressed.result"
    );

    // When explicit_user_summary_provided is false, fallback to compressed.result remains intact.
    let implicit_admitted = AdmittedCloseTurn {
        explicit_user_summary_provided: false,
        ..admitted
    };
    let post_fallback = s5_turn_end_post_commit_plan()
        .run(
            &TurnEndPostCommitContext {
                task_id: "t-1",
                snap_project_id: Some("proj-a"),
                committed: &committed,
                admitted: &implicit_admitted,
            },
            TurnEndPostCommitRequest {
                effect: CloseTurnEffectKind::Idle,
                check_board_lost_wakeup: true,
                post_review_ok_board_message: false,
                emit_user_chat: true,
                has_inflight_delegations: false,
            },
        )
        .expect("fallback post commit plan");
    assert_eq!(
        post_fallback.conclusion_body.as_deref(),
        Some("internal english result"),
        "when no explicit userSummary is provided, compressed.result remains the fallback"
    );

    let post_inflight = s5_turn_end_post_commit_plan()
        .run(
            &TurnEndPostCommitContext {
                task_id: "t-1",
                snap_project_id: Some("proj-a"),
                committed: &committed,
                admitted: &implicit_admitted,
            },
            TurnEndPostCommitRequest {
                effect: CloseTurnEffectKind::Idle,
                check_board_lost_wakeup: true,
                post_review_ok_board_message: false,
                emit_user_chat: true,
                has_inflight_delegations: true,
            },
        )
        .expect("inflight standby post commit plan");
    assert_eq!(
        post_inflight.user_delivery_mode,
        TurnEndUserDeliveryMode::PlainStandbyNote
    );
    assert_eq!(post_inflight.conclusion_body, None);
}

#[test]
fn task_close_with_own_agent_key_returns_actionable_self_close_hint() {
    let ctx = CloseTurnContext {
        target_task: None,
        expected_turn_snapshot: None,
        live_child_ids: Vec::new(),
        live_outgoing_ticket_ids: Vec::new(),
        report_event: None,
        probed_report_file: None,
        is_shared_main_session: true,
        target_belongs_to_holder_project: true,
        unsettled_inbound_ticket_id: None,
        has_inflight_delegations: false,
        requires_engineering_review: false,
        has_valid_review_escalation_recipient: false,
        delivery_facts: None,
        delivery_facts_error: None,
        parent_prior_valid_rejection_count: 0,
        has_committed_review_handoff: false,
    };
    let req = CloseTurnRequest(Box::new(CloseTurnRequestBody {
        mode: CloseTurnMode::TaskClose,
        target_task_id: "proj-a:tech_master",
        caller_task_id: "task-tm-1",
        holder: "proj-a:tech_master",
        outcome: "succeeded",
        raw_summary: Some("done"),
        user_reply: Some("final summary"),
        raw_stop_reason: Some("completed"),
        raw_next_step: Some("none"),
        raw_delivery_outcome: None,
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
    }));
    let err = s4_task_close_turn()
        .run(&ctx, req)
        .expect("chip run")
        .expect_err("must reject unknown taskId matching holder agentKey");
    let msg = err.to_string();
    assert!(
        msg.contains("agentKey") && msg.contains("taskId=\"\""),
        "expected actionable agentKey self-close hint, got: {msg}"
    );
}

#[test]
fn cascade_close_plan_includes_detached_completed_children_for_tech_master() {
    let root = sample_task("t-tm", "proj-a:tech_master", TaskStatus::Succeeded);
    let mut detached_done = sample_task("t-shadow-done", "proj-a:implicit", TaskStatus::ReadyForReview);
    detached_done.creator_id = Some("proj-a:tech_master".into());
    detached_done.delivery_outcome = Some(DeliveryOutcome::VerifiedDelivered);

    let tasks = HashMap::from([
        ("t-tm".to_string(), Arc::new(root)),
        ("t-shadow-done".to_string(), Arc::new(detached_done)),
    ]);
    let active = HashSet::new();
    let queue = VecDeque::new();
    let plan = s5_cascade_close_children_plan()
        .run(
            &CascadeCloseContext {
                parent_task_id: "t-tm",
                parent_outcome: "succeeded",
                tasks: &tasks,
                active: &active,
                queue: &queue,
            },
            CascadeCloseRequest {
                parent_outcome_succeeded: true,
            },
        )
        .expect("cascade plan");
    assert!(
        plan.directives
            .iter()
            .any(|d| d.child_task_id == "t-shadow-done"),
        "top-level TechMaster cascade close must include its detached completed children: {:?}",
        plan.directives
    );
}
