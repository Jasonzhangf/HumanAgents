use ha_operators::shared_chips::{
    shared_actor_role_chip, shared_fsm_transition_chip, shared_task_lifecycle_chip,
    shared_time_window_chip, SharedActorRoleRequest, SharedChipPolicyTable,
    SharedFsmTransitionPolicy, SharedFsmTransitionRequest, SharedTaskLifecycleRequest,
    SharedTimeWindowPolicyTable, SharedTimeWindowRequest, SHARED_TIME_WINDOW_POLICY_TABLE,
    TASK_LIFECYCLE_PREDICATE_POLICY,
};
use ha_types::{SubagentRole, TaskStatus};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_shared_time_window_chip_handles_clock_skew_zero_window_and_expiry() {
    let chip = shared_time_window_chip();
    let policy = SHARED_TIME_WINDOW_POLICY_TABLE;

    // Clock skew (now < anchor) must never underflow or falsely expire.
    let skewed = chip
        .run(
            &policy,
            SharedTimeWindowRequest {
                now_ms: 1_000,
                anchor_ms: 5_000,
                window_ms: 3_000,
            },
        )
        .expect("skewed time window");
    assert_eq!(skewed.elapsed_ms, 0);
    assert_eq!(skewed.remaining_ms, 3_000);
    assert!(!skewed.expired);

    // Zero window expires immediately.
    let zero = chip
        .run(
            &policy,
            SharedTimeWindowRequest {
                now_ms: 1_000,
                anchor_ms: 1_000,
                window_ms: 0,
            },
        )
        .expect("zero time window");
    assert!(zero.expired);
    assert_eq!(zero.remaining_ms, 0);

    // Exact boundary expires.
    let exact = chip
        .run(
            &SharedTimeWindowPolicyTable {
                zero_window_expires_immediately: true,
            },
            SharedTimeWindowRequest {
                now_ms: 4_000,
                anchor_ms: 1_000,
                window_ms: 3_000,
            },
        )
        .expect("exact expiry");
    assert_eq!(exact.elapsed_ms, 3_000);
    assert_eq!(exact.remaining_ms, 0);
    assert!(exact.expired);
}

#[test]
fn whitebox_shared_actor_role_chip_classifies_all_roles() {
    let chip = shared_actor_role_chip();
    let policy = SharedChipPolicyTable;

    let ceo = chip
        .run(
            &policy,
            SharedActorRoleRequest {
                actor_key: "global:ceo",
                subagent_role: None,
                is_design_member: false,
            },
        )
        .expect("ceo role");
    assert!(ceo.is_ceo);
    assert!(ceo.is_control_plane);
    assert!(!ceo.is_reviewer);

    let reviewer = chip
        .run(
            &policy,
            SharedActorRoleRequest {
                actor_key: "demo:implicit",
                subagent_role: Some(SubagentRole::Reviewer),
                is_design_member: false,
            },
        )
        .expect("reviewer role");
    assert!(reviewer.is_reviewer);
    assert!(!reviewer.is_control_plane);
}

#[test]
fn whitebox_shared_task_lifecycle_chip_table_predicates() {
    let chip = shared_task_lifecycle_chip();

    let succeeded = chip
        .run(
            &TASK_LIFECYCLE_PREDICATE_POLICY,
            SharedTaskLifecycleRequest {
                status: TaskStatus::Succeeded,
            },
        )
        .expect("succeeded");
    assert!(succeeded.is_terminal);
    assert!(succeeded.is_closed_success);
    assert!(!succeeded.is_live);
    assert!(!succeeded.is_failed_or_cancelled);

    let running = chip
        .run(
            &TASK_LIFECYCLE_PREDICATE_POLICY,
            SharedTaskLifecycleRequest {
                status: TaskStatus::Running,
            },
        )
        .expect("running");
    assert!(!running.is_terminal);
    assert!(running.is_live);
    assert!(!running.is_waiting_or_paused);

    let failed = chip
        .run(
            &TASK_LIFECYCLE_PREDICATE_POLICY,
            SharedTaskLifecycleRequest {
                status: TaskStatus::Failed,
            },
        )
        .expect("failed");
    assert!(failed.is_terminal);
    assert!(failed.is_failed_or_cancelled);
}

#[test]
fn whitebox_shared_fsm_transition_chip_evaluates_memory_reconcile_fsm() {
    use ha_operators::fsm::{
        memory_reconcile_run_transitions, MemoryReconcileRunOp, MemoryReconcileRunState,
    };

    let chip = shared_fsm_transition_chip::<MemoryReconcileRunState, MemoryReconcileRunOp, ()>();
    let policy = SharedFsmTransitionPolicy {
        table: memory_reconcile_run_transitions(),
        deny_reason: |_, _| "denied",
    };

    let next = chip
        .run(
            &policy,
            SharedFsmTransitionRequest {
                state: MemoryReconcileRunState::Running,
                op: MemoryReconcileRunOp::Complete,
                ctx: &(),
            },
        )
        .expect("valid transition");
    assert_eq!(next, MemoryReconcileRunState::Completed);

    let err = chip
        .run(
            &policy,
            SharedFsmTransitionRequest {
                state: MemoryReconcileRunState::Completed,
                op: MemoryReconcileRunOp::Fail,
                ctx: &(),
            },
        )
        .expect_err("terminal state must reject transition");
    assert_eq!(err, "denied");
}
