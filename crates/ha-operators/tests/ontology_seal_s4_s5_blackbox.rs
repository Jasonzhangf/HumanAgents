use ha_operators::fsm::{
    DispatchReviewPolicy, RuntimePolicyTableOverride, ToolPolicyProfile, TurnLoopState,
    TurnStepCounters, TurnToolPolicy,
};
use ha_operators::review_op::{
    AcceptanceConsumer, DelegatedChildrenAcceptanceFact, ReviewTier,
};
use ha_operators::subjects::{
    s4_execution::{
        s4_task_create_admission, s4_task_mutation, s4_task_wakeup, TaskCreateAdmissionRequest,
        TaskMutationContext, TaskMutationRequest, TaskWakeupContext, TaskWakeupRequest,
    },
    s5_turn_verification::{
        s5_review_acceptance, s5_stream_step_route, s5_tool_exec_gate, ReviewAcceptanceRequest,
        StreamStepRouteRequest, StreamStepStage, ToolExecGateRequest,
        DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE, DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
        DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
    },
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    ConsoleAgentRole, DeliveryOutcome, SandboxConfig, StreamStepRoute, TaskCreateRoute,
    TaskCreateTrust, TaskMutationMode, TaskSnapshot, TaskWakeupRoute, ToolBatchExecutionMode,
    TurnStepRef,
};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashMap;
use std::sync::Arc;

fn sample_snapshot(task_id: &str, status: &str) -> TaskSnapshot {
    serde_json::from_value(serde_json::json!({
        "taskId": task_id,
        "title": "Sample",
        "directive": "Do work",
        "projectId": "proj-demo",
        "agentKey": "proj-demo:explicit",
        "currentOwner": "proj-demo:explicit",
        "ownerEpoch": 1,
        "taskKind": "work",
        "status": status,
        "createdAt": "2026-12-30T00:00:00Z",
        "updatedAt": "2026-12-30T00:00:00Z"
    }))
    .expect("deserialize sample snapshot")
}

#[test]
fn s4_producer_chips_emit_sealed_proofs_with_getters_and_into_parts() {
    let tasks: HashMap<String, Arc<TaskSnapshot>> = HashMap::new();
    let create = s4_task_create_admission()
        .run(
            &tasks,
            TaskCreateAdmissionRequest {
                input: Box::new(TaskCreateInput {
                    title: "Seal S4".to_string(),
                    directive: "Verify sealed create".to_string(),
                    project_id: Some("proj-demo".to_string()),
                    agent_key: Some("proj-demo:explicit".to_string()),
                    creator_id: Some("user".to_string()),
                    ..Default::default()
                }),
                trust: TaskCreateTrust::Internal,
                auto_dispatch: true,
                pending_cross_ticket: false,
                fallback_task_id: "task-seal-create".to_string(),
                reviewer_parent_snapshot: None,
                bound_ticket: None,
            },
        )
        .expect("chip run")
        .expect("admitted create");
    assert_eq!(create.task().task_id(), "task-seal-create");
    assert_eq!(create.route(), &TaskCreateRoute::CreateNew);
    assert!(create.auto_dispatch());
    let create_parts = create.into_parts();
    assert_eq!(create_parts.task.task_id(), "task-seal-create");

    let snap = sample_snapshot("task-seal-wake", "queued");
    let wakeup = s4_task_wakeup()
        .run(
            &TaskWakeupContext {
                snapshot: Some(&snap),
                is_active: false,
                already_persisted_in_input: false,
                delivery_event_id: None,
            },
            TaskWakeupRequest {
                task_id: "task-seal-wake",
                reopen_reason: "manual",
                progress_note: Some("note"),
                source: "user",
            },
        )
        .expect("admitted wakeup");
    assert_eq!(wakeup.route(), TaskWakeupRoute::EnqueueDirectly);
    assert_eq!(wakeup.source(), "user");
    assert_eq!(wakeup.progress_note(), Some("note"));
    let wakeup_parts = wakeup.into_parts();
    assert_eq!(wakeup_parts.reopen_reason, "manual");

    let mutation = s4_task_mutation()
        .run(
            &TaskMutationContext {
                target_snapshot: Some(&snap),
                target_task_id: "task-seal-wake",
                caller_task_id: "task-caller",
                caller_agent_key: "proj-demo:explicit",
                origin_anchor: None,
                existing_queued_followup_id: None,
                delivery_mode: None,
            },
            TaskMutationRequest {
                title: Some("Updated"),
                progress_note: Some("patched"),
                directive: None,
                stage: None,
            },
        )
        .expect("admitted mutation");
    assert_eq!(mutation.task().task_id(), "task-seal-wake");
    assert_eq!(mutation.mode(), TaskMutationMode::PatchInPlace);
    assert_eq!(mutation.title(), Some("Updated"));
    assert!(mutation.edited_in_queue());
    let mutation_parts = mutation.into_parts();
    assert_eq!(mutation_parts.progress_note.as_deref(), Some("patched"));
}

#[test]
fn s5_producer_chips_emit_sealed_proofs_with_getters_and_into_parts() {
    let tool_batch = s5_tool_exec_gate()
        .run(
            &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
            ToolExecGateRequest {
                turn_step: TurnStepRef::new("task-s5", 0).unwrap(),
                role: ConsoleAgentRole::Explicit,
                project_id: None,
                base_sandbox: Box::new(SandboxConfig::default()),
                policy_overrides: Box::new(RuntimePolicyTableOverride::default()),
                tool_policy: Box::new(TurnToolPolicy {
                    profile: ToolPolicyProfile::StandardRole,
                    allowed_names: &[],
                    denied_names: &[],
                    forbid_high_risk_writes: false,
                    is_design_agent: false,
                    is_reviewer_subagent: false,
                    is_auditor_subagent: false,
                    allow_ask_user: true,
                    tools: Vec::new(),
                }),
                write_scope: Box::new(Vec::new()),
                tool_calls: Vec::new(),
            },
        )
        .expect("admitted tool batch");
    assert_eq!(tool_batch.turn_step().task_id(), "task-s5");
    assert_eq!(tool_batch.mode(), ToolBatchExecutionMode::AllDenied);
    assert!(tool_batch.authorized_calls().is_empty());
    assert!(tool_batch.denied_results().is_empty());
    let batch_parts = tool_batch.into_parts();
    assert_eq!(batch_parts.mode, ToolBatchExecutionMode::AllDenied);

    let route = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: TurnStepRef::new("task-s5", 1).unwrap(),
                counters: TurnStepCounters {
                    phase: TurnLoopState::Preparing,
                    ..Default::default()
                },
                stage: StreamStepStage::Entry {
                    has_external_backend: false,
                    backend_prepared: false,
                },
                aborted: false,
            },
        )
        .expect("admitted route");
    assert_eq!(route.turn_step().step_index(), 1);
    assert_eq!(route.route(), StreamStepRoute::PrepareAndCompact);
    assert!(route.continue_loop());
    let route_parts = route.into_parts();
    assert_eq!(route_parts.route, StreamStepRoute::PrepareAndCompact);

    let review = s5_review_acceptance()
        .run(
            &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
            ReviewAcceptanceRequest {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-s5".to_string(),
                target_task_id: Some("task-s5".to_string()),
                requires_engineering_review: false,
                review_tier: ReviewTier::L0MechanicalExempt,
                dispatch_review_policy: DispatchReviewPolicy::Exempt,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: false,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: Box::new(DelegatedChildrenAcceptanceFact::default()),
            },
        )
        .expect("admitted review");
    assert_eq!(review.subject_label(), "task-s5");
    assert_eq!(review.target_task_id(), Some("task-s5"));
    assert_eq!(review.current_delivery_version(), 1);
    assert!(review.is_allowed());
    let review_parts = review.into_parts();
    assert_eq!(review_parts.subject_label, "task-s5");
}
