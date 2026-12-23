use ha_operators::escalation_op::is_pending_approval_candidate;
use ha_operators::fsm::{
    evaluate_task_outcome_notification_table, resolve_anomaly_escalation_fallback,
    resolve_outcome_delivery_journal_kind, AnomalyEscalationFallback, TaskOutcomeNotifyAction,
    TaskOutcomeNotifyFacts, TaskOutcomeStatusBucket,
};
use ha_operators::subjects::s11_session_live_projection::{
    s11_subagent_milestone_plan, SubagentMilestonePlanContext, SubagentMilestonePlanRequest,
};
use ha_types::{
    CallChainStallDiagnosis, DeliveryOutcome, MilestoneKind, TaskLiveStats, TaskSnapshot,
    TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn sample_snap(status: TaskStatus, stage: TaskStage) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": "task-anom-1",
        "title": "推进鸿蒙修复与真机验证",
        "directive": "execute",
        "ownerEpoch": 1,
        "status": status,
        "stage": stage,
        "agentKey": "proj-48522357:implicit",
        "createdAt": "2026-12-23T01:00:00Z",
        "updatedAt": "2026-12-23T01:52:00Z"
    }))
    .expect("valid TaskSnapshot")
}

#[test]
fn normal_waiting_executing_task_is_not_classified_as_problem_or_approval() {
    let snap = sample_snap(TaskStatus::Waiting, TaskStage::Executing);
    let stats = TaskLiveStats::default();
    let ctx = SubagentMilestonePlanContext {
        snap: &snap,
        live_stats: &stats,
        stall_diagnosis: None,
        semantic_stage: "等待内部交付",
    };

    // With live descendants (like FIClash task-047c2945 -> task-e565a396): Active, NOT Problem.
    let active_wait = s11_subagent_milestone_plan()
        .run(
            &ctx,
            SubagentMilestonePlanRequest {
                has_live_reviewer: false,
                waiting_on_timer: false,
                has_live_descendants: true,
                runtime_busy: false,
                summary_max_chars: 240,
            },
        )
        .expect("milestone chip");
    assert_eq!(active_wait.kind, MilestoneKind::Active);
    assert_eq!(active_wait.headline, "子任务推进中");

    // Without live descendants or timer: Handoff, NOT Problem.
    let idle_wait = s11_subagent_milestone_plan()
        .run(
            &ctx,
            SubagentMilestonePlanRequest {
                has_live_reviewer: false,
                waiting_on_timer: false,
                has_live_descendants: false,
                runtime_busy: false,
                summary_max_chars: 240,
            },
        )
        .expect("milestone chip");
    assert_eq!(idle_wait.kind, MilestoneKind::Handoff);
    assert_eq!(idle_wait.headline, "等待内部交付");

    // Approval candidate filter rejects bare Waiting+Executing.
    assert!(!is_pending_approval_candidate(
        false, false, false, false, false, false
    ));
    assert!(!is_pending_approval_candidate(
        false, true, false, false, false, false
    ));
    assert!(is_pending_approval_candidate(
        true, false, false, false, false, false
    ));
    assert!(is_pending_approval_candidate(
        false, true, true, false, false, false
    ));
    assert!(is_pending_approval_candidate(
        false, true, false, true, false, false
    ));
    assert!(is_pending_approval_candidate(
        false, true, false, false, true, false
    ));
    assert!(is_pending_approval_candidate(
        false, true, false, false, false, true
    ));
}

#[test]
fn real_problem_distinguishes_actively_handling_vs_stalled() {
    let stats = TaskLiveStats::default();
    let stall = CallChainStallDiagnosis {
        suspected: true,
        threshold_secs: 600,
        chain_last_activity_at: "2026-12-23T01:00:00Z".into(),
        chain_idle_secs: 900,
        stalled_task_id: "task-anom-1".into(),
        stalled_title: "推进鸿蒙修复与真机验证".into(),
        stalled_agent_key: "proj-48522357:implicit".into(),
        stalled_role: Some("worker".into()),
        stalled_status: "running".into(),
        stalled_since: "2026-12-23T01:00:00Z".into(),
        stalled_idle_secs: 900,
        stuck_step: "exec_command".into(),
        call_chain_path: vec!["task-anom-1".into()],
        superior_target: "proj-48522357:explicit".into(),
        explicit_target: "proj-48522357:explicit".into(),
    };

    let cases = [
        (sample_snap(TaskStatus::Failed, TaskStage::Closed), None),
        (sample_snap(TaskStatus::Blocked, TaskStage::Executing), None),
        (
            sample_snap(TaskStatus::Waiting, TaskStage::WaitingUser),
            None,
        ),
        (
            {
                let mut s = sample_snap(TaskStatus::Waiting, TaskStage::Executing);
                s.delivery_outcome = Some(DeliveryOutcome::Rejected);
                s
            },
            None,
        ),
        (
            sample_snap(TaskStatus::Running, TaskStage::Executing),
            Some(&stall),
        ),
    ];

    for (snap, stall_opt) in &cases {
        let ctx = SubagentMilestonePlanContext {
            snap,
            live_stats: &stats,
            stall_diagnosis: *stall_opt,
            semantic_stage: "异常",
        };
        let handling = s11_subagent_milestone_plan()
            .run(
                &ctx,
                SubagentMilestonePlanRequest {
                    has_live_reviewer: false,
                    waiting_on_timer: false,
                    has_live_descendants: false,
                    runtime_busy: true,
                    summary_max_chars: 240,
                },
            )
            .expect("handling milestone");
        assert_eq!(handling.kind, MilestoneKind::Problem);
        assert_eq!(handling.headline, "异常处理中");

        let stalled = s11_subagent_milestone_plan()
            .run(
                &ctx,
                SubagentMilestonePlanRequest {
                    has_live_reviewer: false,
                    waiting_on_timer: false,
                    has_live_descendants: false,
                    runtime_busy: false,
                    summary_max_chars: 240,
                },
            )
            .expect("stalled milestone");
        assert_eq!(stalled.kind, MilestoneKind::Problem);
        assert_ne!(stalled.headline, "异常处理中");
    }
}

#[test]
fn non_delegated_implicit_failures_and_blocks_escalate_to_explicit() {
    let base = TaskOutcomeNotifyFacts {
        is_user_facing_role: false,
        is_delegated_child: false,
        is_background_internal: false,
        status_bucket: TaskOutcomeStatusBucket::Failed,
        requires_manager_acceptance: false,
        is_reviewer: false,
        has_automatic_successor: false,
    };
    assert_eq!(
        evaluate_task_outcome_notification_table(base),
        TaskOutcomeNotifyAction::WakeParentToReport
    );
    assert_eq!(
        evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
            status_bucket: TaskOutcomeStatusBucket::Blocked,
            ..base
        }),
        TaskOutcomeNotifyAction::WakeParentToReport
    );
    assert_eq!(
        evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
            status_bucket: TaskOutcomeStatusBucket::SucceededOrClosed,
            ..base
        }),
        TaskOutcomeNotifyAction::None
    );
    assert_eq!(
        evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
            status_bucket: TaskOutcomeStatusBucket::Stopped,
            ..base
        }),
        TaskOutcomeNotifyAction::None
    );

    assert_eq!(
        resolve_outcome_delivery_journal_kind(TaskOutcomeStatusBucket::Failed),
        Some("task.failed")
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kind(TaskOutcomeStatusBucket::Blocked),
        Some("task.blocked")
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kind(TaskOutcomeStatusBucket::Stopped),
        Some("task.stopped")
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kind(TaskOutcomeStatusBucket::SucceededOrClosed),
        None
    );
    assert_eq!(
        resolve_outcome_delivery_journal_kind(TaskOutcomeStatusBucket::Live),
        None
    );

    assert_eq!(
        resolve_anomaly_escalation_fallback(true, false, true, false),
        AnomalyEscalationFallback::UseCreator
    );
    assert_eq!(
        resolve_anomaly_escalation_fallback(true, false, false, false),
        AnomalyEscalationFallback::UseCreator
    );
    assert_eq!(
        resolve_anomaly_escalation_fallback(false, true, false, true),
        AnomalyEscalationFallback::EscalateProjectExplicit
    );
    assert_eq!(
        resolve_anomaly_escalation_fallback(false, false, true, false),
        AnomalyEscalationFallback::EscalateProjectExplicit
    );
    assert_eq!(
        resolve_anomaly_escalation_fallback(false, false, true, true),
        AnomalyEscalationFallback::None
    );
    assert_eq!(
        resolve_anomaly_escalation_fallback(false, false, false, false),
        AnomalyEscalationFallback::None
    );
}
