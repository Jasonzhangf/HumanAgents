//! Whitebox behavioral regression tests for Z2 Batch 1 `@chip:circuit-pure` core decision circuits:
//! - `S4TaskCloseTurn` (`close_turn.rs`)
//! - `S8DesignDeliverablePlan` & `S8DesignRoundSettlement` (`s8_design_lifecycle.rs`)
//! - `S5ExplicitSessionConclusionPlan`, `S5TicketDeliveryAcceptancePlan`, `S5CascadeCloseChildrenPlan` (`s5_terminal_review_plan.rs`)
use std::sync::Arc;

use ha_operators::fsm::DesignOp;
use ha_operators::review_op::{
    AcceptanceConsumer, EngineeringDeliveryAcceptanceVerdict, ReviewTier,
};
use ha_operators::subjects::s4_execution::s4_task_close_turn;
use ha_operators::subjects::s5_terminal_review_plan::{
    build_dispatch_log_event_pure, evaluate_detached_cascade_outcome,
    is_registered_agent_in_keys_pure, resolve_default_conclusion_outcome,
    s5_cascade_close_children_plan, s5_explicit_session_conclusion_plan,
    s5_ticket_delivery_acceptance_plan, CascadeCloseContext, CascadeCloseRequest,
    ExplicitConclusionPlan, ExplicitConclusionPlanContext, ExplicitConclusionPlanRequest,
    TerminalReviewPolicyTable, TicketAcceptancePlanContext, TicketAcceptancePlanRequest,
};
use ha_operators::subjects::s8_design_lifecycle::{
    adjudicate_design_member_turn_output, fold_design_turn_journal, plan_design_continue,
    plan_design_participant_impacts, s8_design_deliverable_plan, s8_design_round_settlement,
    AdmittedDesignRoundOutcome, DesignBugDeliverableAction, DesignDeliverableContext,
    DesignDeliverableMode, DesignDeliverablePlanRequest, DesignRoundSettlementContext,
    DesignRoundSettlementRequest,
};
use ha_types::{
    BugKind, CloseTurnContext, CloseTurnEffectKind, CloseTurnMode, CloseTurnRequest,
    CloseTurnRequestBody, DeliveryOutcome, DesignParticipant, DesignReviewEntry,
    DesignRoundStatus, DesignSession, DesignSessionStatus, DesignVerdict, JournalEntry,
    KernelError, SubagentRole, TaskKind, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
    TicketStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

fn make_task(id: &str, agent: &str, status: TaskStatus) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "execute",
        "ownerEpoch": 3,
        "status": status,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z",
    }))
    .expect("valid TaskSnapshot");
    snap.project_id = Some("proj-z2".to_string());
    snap.agent_key = Some(agent.to_string());
    snap.current_owner = Some(agent.to_string());
    snap.stage = Some(TaskStage::Executing);
    snap
}

#[test]
fn z2a_target_files_declare_circuit_pure_header_and_zero_sdk_ops_drift() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for rel in [
        "src/subjects/s4_execution/close_turn.rs",
        "src/subjects/s8_knowledge_design/s8_design_lifecycle.rs",
        "src/subjects/s5_turn_verification/s5_terminal_review_plan.rs",
    ] {
        let src = std::fs::read_to_string(manifest_dir.join(rel)).expect(rel);
        assert!(
            src.lines()
                .take(5)
                .any(|line| line.trim() == "// @chip:circuit-pure"),
            "{rel} must declare // @chip:circuit-pure"
        );
    }

    assert_eq!(
        pipeline_runtime::operators::mux::mux2_owned(true, String::from("ok"), String::from("no")),
        "ok"
    );
    assert_eq!(
        pipeline_runtime::operators::mux::priority_mux_owned(
            [(false, String::from("a")), (true, String::from("b"))],
            String::from("c"),
        ),
        "b"
    );
    let rows = [("failed", 1u8), ("stopped", 2u8)];
    assert_eq!(
        pipeline_runtime::operators::lut::map_key_or(&rows, &"stopped", 0),
        Ok(2)
    );
    assert_eq!(
        pipeline_runtime::operators::lut::map_key_or(&rows, &"other", 0),
        Ok(0)
    );
}

#[test]
fn z2a_s4_close_turn_enforces_top_level_contract_and_reviewer_receipt_guards() {
    let empty_ctx = CloseTurnContext::default();
    let res = s4_task_close_turn()
        .run(
            &empty_ctx,
            CloseTurnRequest::new(CloseTurnRequestBody {
                mode: CloseTurnMode::TaskClose,
                target_task_id: "proj-z2:explicit",
                caller_task_id: "t-self",
                holder: "proj-z2:explicit",
                outcome: "succeeded",
                raw_summary: Some("done"),
                user_reply: Some("done"),
                raw_stop_reason: Some("completed"),
                raw_next_step: Some("none"),
                raw_delivery_outcome: None,
                checkpoint_title: None,
                should_rollback: false,
                explicit_verdict: None,
                raw_report_path: None,
                wait_since_board_seq: None,
                raw_wake_on_board: None,
            }),
        )
        .expect("pure chip envelope");
    let err = res.expect_err("unknown task must error");
    assert!(format!("{err:?}").contains("这是你的 agentKey 而非 taskId"));

    let target = make_task("t-top", "proj-z2:explicit", TaskStatus::Running);
    let ctx = CloseTurnContext {
        target_task: Some(target),
        target_belongs_to_holder_project: true,
        is_shared_main_session: true,
        ..CloseTurnContext::default()
    };
    let ok_close = s4_task_close_turn()
        .run(
            &ctx,
            CloseTurnRequest::new(CloseTurnRequestBody {
                mode: CloseTurnMode::TaskClose,
                target_task_id: "t-top",
                caller_task_id: "t-top",
                holder: "proj-z2:explicit",
                outcome: "succeeded",
                raw_summary: Some("完成 Z2 零分支改造"),
                user_reply: Some("已完成 Z2 第一批改造并通过验证"),
                raw_stop_reason: Some("completed"),
                raw_next_step: Some("无需后续动作"),
                raw_delivery_outcome: Some("verified_delivered"),
                checkpoint_title: Some("Z2 done"),
                should_rollback: false,
                explicit_verdict: None,
                raw_report_path: None,
                wait_since_board_seq: None,
                raw_wake_on_board: None,
            }),
        )
        .expect("chip envelope")
        .expect("admitted close");
    assert_eq!(ok_close.effect, CloseTurnEffectKind::Close);
    assert_eq!(
        ok_close.effective_delivery_outcome,
        Some(DeliveryOutcome::VerifiedDelivered)
    );
    assert_eq!(
        ok_close.effective_user_delivery,
        "已完成 Z2 第一批改造并通过验证"
    );

    let mut reviewer_task = make_task("t-rev", "proj-z2:implicit", TaskStatus::Running);
    reviewer_task.parent_task_id = Some("t-top".to_string());
    reviewer_task.subagent_role = Some(SubagentRole::Reviewer);
    let rev_ctx = CloseTurnContext {
        target_task: Some(reviewer_task),
        ..CloseTurnContext::default()
    };
    let rev_err = s4_task_close_turn()
        .run(
            &rev_ctx,
            CloseTurnRequest::new(CloseTurnRequestBody {
                mode: CloseTurnMode::TurnEnd,
                target_task_id: "t-rev",
                caller_task_id: "t-rev",
                holder: "proj-z2:implicit",
                outcome: "succeeded",
                raw_summary: Some("LGTM"),
                user_reply: None,
                raw_stop_reason: None,
                raw_next_step: None,
                raw_delivery_outcome: None,
                checkpoint_title: None,
                should_rollback: false,
                explicit_verdict: None,
                raw_report_path: None,
                wait_since_board_seq: None,
                raw_wake_on_board: Some("mentions_only"),
            }),
        )
        .expect("chip envelope")
        .expect_err("missing reviewer verdict must fail");
    assert!(matches!(rev_err, KernelError::Invalid(_)));
}

#[test]
fn z2a_s8_design_lifecycle_truncates_utf8_deliverables_and_settles_rounds_purely() {
    let participants = vec![
        DesignParticipant {
            id: "p1".into(),
            name: "Arch".into(),
            provider_id: "p".into(),
            model: "m1".into(),
            effort: None,
        },
        DesignParticipant {
            id: "p2".into(),
            name: "Critic".into(),
            provider_id: "p".into(),
            model: "m2".into(),
            effort: None,
        },
    ];
    let session = DesignSession {
        design_id: "design-z2a00001".into(),
        project_id: "proj-z2".into(),
        workspace_cwd: None,
        title: "零分支电路设计".into(),
        goal: "全表驱动无手写分支".into(),
        participants: participants.clone(),
        current_round: 1,
        round_budget: 2,
        status: DesignSessionStatus::Ready,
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
        created_at: "2026-12-21T00:00:00Z".into(),
        updated_at: "2026-12-21T00:00:00Z".into(),
    };

    let cont = plan_design_continue(&session, Some(4));
    assert_eq!(cont.design_op, DesignOp::Start);
    assert_eq!(cont.next_current_round, 1);
    assert_eq!(cont.next_round_budget, 4);

    let long_utf8 = "芯片🚀".repeat(600);
    let deliv_ctx = DesignDeliverableContext {
        session: &session,
        shared_doc_disk_body: Some(&long_utf8),
        kind_raw: Some("BUG"),
        severity: Some("p0"),
        existing_bug_exists: false,
        final_doc_path_display: "/tmp/design-final.md",
    };
    let admitted = s8_design_deliverable_plan()
        .run(
            &deliv_ctx,
            DesignDeliverablePlanRequest {
                mode: DesignDeliverableMode::DeliverToBug,
            },
        )
        .expect("deliverable plan");
    match admitted.0.bug_action.expect("bug action") {
        DesignBugDeliverableAction::CreateNewBug {
            kind,
            bug_title,
            bug_desc,
            ..
        } => {
            assert_eq!(kind, BugKind::Bug);
            assert_eq!(bug_title, "[Design Bug] 零分支电路设计");
            assert!(bug_desc.contains("（摘要已截断，完整设计方案请直接查阅上方独立文档文件。）"));
        }
        other => panic!("expected CreateNewBug, got {other:?}"),
    }

    let reviews = vec![DesignReviewEntry {
        round: 2,
        reviewer_id: "p2".into(),
        reviewer_name: "Critic".into(),
        provider_id: "p".into(),
        model: "m2".into(),
        verdict: DesignVerdict::Revise,
        pros: String::new(),
        cons: "need table".into(),
        alternative_proposal: String::new(),
        raw_markdown: "VERDICT: REVISE".into(),
        error: None,
        task_id: None,
        created_at: "2026-12-21T00:01:00Z".into(),
    }];
    let round_ctx = DesignRoundSettlementContext {
        participants: &participants,
        reviews: &reviews,
        shared_doc_disk_body: None,
        round_summary: "draft v2",
    };
    let round_out = s8_design_round_settlement()
        .run(
            &round_ctx,
            DesignRoundSettlementRequest {
                round_num: 2,
                round_budget: 2,
                current_round_status: DesignRoundStatus::Reviewing,
            },
        )
        .expect("round settlement");
    assert!(matches!(
        round_out,
        AdmittedDesignRoundOutcome::PauseBudgetExhausted { next_round: 3, .. }
    ));

    let err_entries = vec![JournalEntry {
        seq: 1,
        ts: "t".into(),
        kind: "task.error".into(),
        data: serde_json::from_value(json!({ "reason": "upstream timeout" })).unwrap(),
    }];
    let (_, folded_err) = fold_design_turn_journal(&err_entries);
    assert_eq!(folded_err.as_deref(), Some("upstream timeout"));
    assert_eq!(
        adjudicate_design_member_turn_output("t-1", "Arch", "m1", false, &err_entries),
        Err("upstream timeout".to_string())
    );

    let mut next_participants = participants.clone();
    next_participants[1].model = "m2-pro".into();
    let impacts = plan_design_participant_impacts(&participants, &next_participants);
    assert_eq!(impacts.len(), 2);
    assert!(!impacts[0].reset_conversation);
    assert!(impacts[1].reset_conversation);
}

#[test]
fn z2a_s5_terminal_review_plan_preserves_wire_tables_and_three_circuits() {
    let reg = HashSet::from(["proj-z2:explicit".to_string()]);
    assert!(!is_registered_agent_in_keys_pure("   ", &reg));
    assert!(is_registered_agent_in_keys_pure("proj-z2:explicit", &reg));
    assert!(is_registered_agent_in_keys_pure("any:key", &HashSet::new()));

    assert_eq!(resolve_default_conclusion_outcome(TaskStatus::Failed), "failed");
    assert_eq!(resolve_default_conclusion_outcome(TaskStatus::Blocked), "blocked");
    assert_eq!(resolve_default_conclusion_outcome(TaskStatus::Stopped), "stopped");
    assert_eq!(resolve_default_conclusion_outcome(TaskStatus::Succeeded), "succeeded");

    let policy = TerminalReviewPolicyTable {
        root_chain_max_hops: 8,
        dispatch_summary_max_chars: 4,
    };
    let ev = build_dispatch_log_event_pure(
        &policy,
        "2026-12-21T00:00:00Z".into(),
        "t-root".into(),
        "t-child",
        Some("t-root"),
        None,
        "proj-z2:implicit",
        None,
        Some(SubagentRole::TechMaster),
        Some(TaskKind::Debug),
        "dispatch",
        "running",
        None,
        Some("零分支测试摘要"),
    );
    assert_eq!(ev.subagent_role.as_deref(), Some("tech_master"));
    assert_eq!(ev.task_kind.as_deref(), Some("debug"));
    assert_eq!(ev.summary.as_deref(), Some("零分支测"));

    assert!(evaluate_detached_cascade_outcome(None));
    assert!(!evaluate_detached_cascade_outcome(Some(
        DeliveryOutcome::ExecutedPendingReview
    )));

    let root = make_task("t-root", "proj-z2:explicit", TaskStatus::Succeeded);
    let mut child = make_task("t-child", "proj-z2:implicit", TaskStatus::ReadyForReview);
    child.parent_task_id = Some("t-root".into());
    child.stage = Some(TaskStage::ReadyForReview);
    let tasks = HashMap::from([
        ("t-root".to_string(), Arc::new(root.clone())),
        ("t-child".to_string(), Arc::new(child)),
    ]);
    let conclusion = s5_explicit_session_conclusion_plan()
        .run(
            &ExplicitConclusionPlanContext {
                snap: &root,
                all_tasks: &tasks,
                registered_agents: &reg,
                origin_initiator_key: "proj-z2:explicit",
                explicit_outcome: None,
                summary: "收口摘要",
                user_delivery: " 最终交付 ",
            },
            ExplicitConclusionPlanRequest {
                has_live_parent: false,
                has_inflight_delegations: false,
            },
        )
        .expect("conclusion plan");
    assert!(matches!(conclusion, ExplicitConclusionPlan::Emit(_)));

    let active = HashSet::new();
    let queue = VecDeque::new();
    let cascade = s5_cascade_close_children_plan()
        .run(
            &CascadeCloseContext {
                parent_task_id: "t-root",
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
    assert_eq!(cascade.directives.len(), 1);
    assert_eq!(cascade.directives[0].child_task_id, "t-child");

    let tkt = TicketRecord {
        ticket_id: "tkt-1".into(),
        parent_ticket_id: None,
        project_id: "proj-z2".into(),
        kind: "coding".into(),
        title: "Coding ticket".into(),
        description: "desc".into(),
        status: TicketStatus::InProgress,
        assignee_agent_key: "proj-z2:implicit".into(),
        from_agent_key: "proj-z2:explicit".into(),
        from_project_id: None,
        from_task_id: None,
        linked_task_id: None,
        remote_origin: None,
        bug_ids: Vec::new(),
        review_receipts: Vec::new(),
        summary: None,
        resolution: None,
        remote_delivery_outcome: Some(DeliveryOutcome::Rejected),
        remote_report_idempotency_key: None,
        remote_report_summary: None,
        remote_delivery_proof: None,
        created_at: "2026-12-21T00:00:00Z".into(),
        updated_at: "2026-12-21T00:00:00Z".into(),
    };
    let empty_facts = BTreeMap::new();
    let verdict = s5_ticket_delivery_acceptance_plan()
        .run(
            &TicketAcceptancePlanContext {
                rec: &tkt,
                remote_receipt_project_id: None,
                local_linked_snap: None,
                local_linked_has_live_kids: false,
                parent_confirmed_ticket_receipts: &[],
                preprobed_report_facts: &empty_facts,
                review_tier: ReviewTier::L1ConsolidatedRoot,
            },
            TicketAcceptancePlanRequest {
                consumer: AcceptanceConsumer::TicketResolve,
                explicit_outcome: Some(DeliveryOutcome::VerifiedDelivered),
            },
        )
        .expect("ticket acceptance");
    assert!(matches!(
        verdict,
        EngineeringDeliveryAcceptanceVerdict::Deny { .. }
    ));
}
