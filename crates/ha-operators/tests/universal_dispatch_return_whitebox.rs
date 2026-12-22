use ha_operators::escalation_op::{resolve_lineage_return_target, LineageReturnCandidates};
use ha_operators::fsm::{
    evaluate_task_outcome_notification_table, TaskOutcomeNotifyAction, TaskOutcomeNotifyFacts,
    TaskOutcomeStatusBucket,
};
use ha_operators::subjects::s5_turn_settlement::{
    s5_ownership_return_settlement, AdmittedOwnershipReturnSettlement, OwnershipReturnContext,
    OwnershipReturnSettlementRequest, OwnershipReturnSettlementRequestBody,
};
use ha_types::{SubagentRole, TaskSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashSet;

#[test]
fn whitebox_task_outcome_notification_always_returns_delegated_child_to_dispatcher() {
    for user_facing in [false, true] {
        for bucket in [
            TaskOutcomeStatusBucket::SucceededOrClosed,
            TaskOutcomeStatusBucket::Failed,
            TaskOutcomeStatusBucket::Blocked,
            TaskOutcomeStatusBucket::Stopped,
        ] {
            let action = evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
                is_user_facing_role: user_facing,
                is_delegated_child: true,
                is_background_internal: false,
                status_bucket: bucket,
                requires_manager_acceptance: false,
                is_reviewer: false,
                has_automatic_successor: false,
            });
            assert_eq!(
                action,
                TaskOutcomeNotifyAction::WakeParentToReport,
                "delegated child must wake dispatcher for user_facing={user_facing} bucket={bucket:?}"
            );
        }

        // Automatic successor DAG edge still suppresses redundant Manager wakeups.
        assert_eq!(
            evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
                is_user_facing_role: user_facing,
                is_delegated_child: true,
                is_background_internal: false,
                status_bucket: TaskOutcomeStatusBucket::SucceededOrClosed,
                requires_manager_acceptance: false,
                is_reviewer: false,
                has_automatic_successor: true,
            }),
            TaskOutcomeNotifyAction::None
        );

        // Top-level (non-delegated) user-facing task reports directly to user.
        assert_eq!(
            evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
                is_user_facing_role: user_facing,
                is_delegated_child: false,
                is_background_internal: false,
                status_bucket: TaskOutcomeStatusBucket::SucceededOrClosed,
                requires_manager_acceptance: false,
                is_reviewer: false,
                has_automatic_successor: false,
            }),
            if user_facing {
                TaskOutcomeNotifyAction::ReportDirectlyToUser
            } else {
                TaskOutcomeNotifyAction::None
            }
        );
    }
}

#[test]
fn whitebox_lineage_return_target_preserves_tech_master_and_every_dispatcher_role() {
    let empty_reg = HashSet::new();
    // Unregistered TechMaster must NOT be skipped in favor of explicit.
    let tm_cands = LineageReturnCandidates {
        parent_agent_key: Some("proj-srv:tech_master"),
        ticket_issuer_key: None,
        creator_id: Some("proj-srv:tech_master"),
        origin_initiator_key: Some("proj-srv:tech_master"),
        project_id: Some("proj-srv"),
    };
    assert_eq!(
        resolve_lineage_return_target(&tm_cands, "proj-srv:implicit", &empty_reg),
        "proj-srv:tech_master"
    );

    // Every registered dispatcher role returns to itself verbatim within its own project scope.
    for role_key in [
        "proj-srv:tech_master",
        "proj-srv:auditor",
        "proj-srv:patrol",
        "proj-srv:implicit",
        "proj-srv:explicit",
        "global:ceo",
    ] {
        let mut reg = HashSet::new();
        reg.insert(role_key.to_string());
        let (proj, holder) = if role_key == "global:ceo" {
            ("global", "global:other_holder")
        } else {
            ("proj-srv", "proj-srv:other_holder")
        };
        let cands = LineageReturnCandidates {
            parent_agent_key: Some(role_key),
            ticket_issuer_key: None,
            creator_id: Some(role_key),
            origin_initiator_key: None,
            project_id: Some(proj),
        };
        assert_eq!(
            resolve_lineage_return_target(&cands, holder, &reg),
            role_key
        );
    }
}

#[test]
fn whitebox_s5_ownership_return_routes_non_implicit_delegated_child_back_to_parent() {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "child-1",
        "title": "Child dispatched by patrol",
        "directive": "run check",
        "ownerEpoch": 1,
        "status": "running",
        "turnCount": 1,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:01:00Z",
    }))
    .unwrap();
    snap.project_id = Some("proj-srv".into());
    snap.parent_task_id = Some("parent-patrol-1".into());
    snap.agent_key = Some("proj-srv:tech_master".into());
    snap.current_owner = Some("proj-srv:tech_master".into());
    snap.creator_id = Some("proj-srv:patrol".into());
    snap.subagent_role = Some(SubagentRole::TechMaster);

    let mut reg = HashSet::new();
    reg.insert("proj-srv:patrol".to_string());
    let ctx = OwnershipReturnContext {
        effective_snap: &snap,
        registered_agents: &reg,
        parent_agent_key: Some("proj-srv:patrol"),
        ticket_issuer_key: None,
        origin_initiator_key: "proj-srv:patrol",
        parent_accounted_delivery_sources: &[],
        has_open_parent_to_wake: true,
        project_has_other_live_tasks: false,
    };
    let res = s5_ownership_return_settlement()
        .run(
            &ctx,
            OwnershipReturnSettlementRequest(Box::new(OwnershipReturnSettlementRequestBody {
                holder: "proj-srv:tech_master".into(),
                outcome: "succeeded".into(),
                explicit_verdict: None,
                summary_note: "done".into(),
                report_path: None,
                reviewed_delivery_version: None,
            })),
        )
        .expect("ownership return plan");
    match res {
        AdmittedOwnershipReturnSettlement::Execute(plan) => {
            assert_eq!(plan.target_owner, "proj-srv:patrol");
        }
        AdmittedOwnershipReturnSettlement::NoReturn => {
            panic!("delegated child must return ownership to its dispatcher")
        }
    }
}
