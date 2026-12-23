use ha_operators::fsm::{
    evaluate_memory_conflict_transition, evaluate_memory_reconcile_run_transition,
    evaluate_plan_step_transition, parse_memory_conflict_op,
    reconcile_plan_step_on_task_terminal, MemoryConflictOp, MemoryConflictState,
    MemoryReconcileRunOp, MemoryReconcileRunState, PlanStepOp,
};
use ha_operators::review_op::{
    evaluate_review_gate_requirement, resolve_review_verdict, ReviewGateFacts,
    ReviewGateRequirement,
};
use ha_types::PlanStepStatus;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2y_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_verification/review_op/gate.rs",
        "src/subjects/s5_turn_verification/review_op/ownership_verdict.rs",
        "src/fsm/memory_reconcile_fsm_op.rs",
        "src/fsm/plan_step_fsm_op.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2y_review_gate_and_verdict_behaviors_preserved() {
    let exempt = evaluate_review_gate_requirement(ReviewGateFacts {
        skips_gate_by_kind: true,
        requires_gate_by_kind: false,
        is_explicit_or_ceo_root: false,
        has_own_write_scope_or_file_changes: true,
        has_non_exempt_engineering_child: false,
    })
    .unwrap();
    assert_eq!(exempt, ReviewGateRequirement::Exempt);
    let required = evaluate_review_gate_requirement(ReviewGateFacts {
        skips_gate_by_kind: false,
        requires_gate_by_kind: true,
        is_explicit_or_ceo_root: false,
        has_own_write_scope_or_file_changes: true,
        has_non_exempt_engineering_child: false,
    })
    .unwrap();
    assert_eq!(required, ReviewGateRequirement::RequireStandaloneMdReview);

    assert_eq!(
        resolve_review_verdict(Some("approved"), "succeeded").unwrap(),
        Some("ok")
    );
    assert_eq!(
        resolve_review_verdict(Some("rejected"), "succeeded").unwrap(),
        Some("rejected")
    );
    assert_eq!(resolve_review_verdict(Some("ok"), "stopped").unwrap(), None);
    assert_eq!(resolve_review_verdict(None, "succeeded").unwrap(), None);
}

#[test]
fn z2y_memory_reconcile_and_plan_step_behaviors_preserved() {
    assert_eq!(
        evaluate_memory_reconcile_run_transition(
            MemoryReconcileRunState::Running,
            MemoryReconcileRunOp::Complete
        )
        .unwrap(),
        MemoryReconcileRunState::Completed
    );
    let terminal_err = evaluate_memory_reconcile_run_transition(
        MemoryReconcileRunState::Completed,
        MemoryReconcileRunOp::Fail,
    )
    .unwrap_err();
    assert!(terminal_err.contains("已终结"));
    let unknown_run_err = evaluate_memory_reconcile_run_transition(
        MemoryReconcileRunState::Unknown,
        MemoryReconcileRunOp::Complete,
    )
    .unwrap_err();
    assert!(unknown_run_err.contains("未知记忆核对运行状态"));

    let op = parse_memory_conflict_op("fix_code").unwrap();
    assert_eq!(
        evaluate_memory_conflict_transition(MemoryConflictState::Open, op).unwrap(),
        MemoryConflictState::ResolvedBug
    );
    let open_err = evaluate_memory_conflict_transition(
        MemoryConflictState::Open,
        MemoryConflictOp::Dismiss,
    )
    .unwrap();
    assert_eq!(open_err, MemoryConflictState::Dismissed);
    let conflict_terminal_err = evaluate_memory_conflict_transition(
        MemoryConflictState::ResolvedBug,
        MemoryConflictOp::Dismiss,
    )
    .unwrap_err();
    assert!(conflict_terminal_err.contains("已裁决收口"));
    let conflict_unknown_err = evaluate_memory_conflict_transition(
        MemoryConflictState::Unknown,
        MemoryConflictOp::Dismiss,
    )
    .unwrap_err();
    assert!(conflict_unknown_err.contains("未知冲突状态"));

    assert_eq!(
        evaluate_plan_step_transition(&PlanStepStatus::Pending, PlanStepOp::Edit).unwrap(),
        PlanStepStatus::Edited
    );
    let plan_err =
        evaluate_plan_step_transition(&PlanStepStatus::Done, PlanStepOp::Start).unwrap_err();
    assert!(plan_err.contains("仅待执行或已修订步骤可开始执行"));
    assert_eq!(
        reconcile_plan_step_on_task_terminal(&PlanStepStatus::InProgress, true),
        Some(PlanStepStatus::Done)
    );
    assert_eq!(
        reconcile_plan_step_on_task_terminal(&PlanStepStatus::Pending, false),
        Some(PlanStepStatus::Skipped)
    );
    assert_eq!(
        reconcile_plan_step_on_task_terminal(&PlanStepStatus::Done, false),
        None
    );
}
