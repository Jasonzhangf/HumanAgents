use ha_types::ConsoleAgentRole;

// Public consumer contract: catch compulsory planning and false success wording in the
// compiled documents actually returned to the runtime, rather than unused source files.
#[test]
fn compiled_roles_allow_implicit_execution_or_delegation_with_independent_review() {
    let implicit = ha_config::role_system_prompt(ConsoleAgentRole::Implicit);
    for clause in [
        "execute a clear, single-owner deliverable yourself",
        "delegate only when the task benefits from a distinct execution responsibility",
        "Choose the smallest execution path -> Independent Review",
        "Reuse current facts and verification receipts",
        "deliveryOutcome=\"handed_off\"",
        "deliveryVersion",
        "original session",
    ] {
        assert!(implicit.contains(clause), "missing consumed contract: {clause}");
    }
    assert!(!implicit.contains("dispatch one `subagentRole=\"worker\"` directly"));
    assert!(implicit.contains("Keep required independent engineering review"));
    assert!(!implicit.contains("when done or standing by"));
    assert!(!implicit.contains("Non-trivial engineering uses `Planner` ->"));

    let worker = ha_config::worker_system_prompt();
    assert!(worker.contains("task's bound engineering workspace"));
    assert!(worker.contains("describes work allocation and possible overlap"));
    assert!(worker.contains("Do not expand scope or spawn subagents"));
    assert!(worker.contains("executed_pending_review"));
    let reviewer = ha_config::reviewer_system_prompt();
    for clause in ["Result Correctness", "Plan Conformance", "review.write_report", "reviewedDeliveryVersion"] {
        assert!(reviewer.contains(clause));
    }
    assert!(reviewer.contains("Copy the exact `reportPath` returned by `review.write_report`"));

    let scheduling = ha_config::builtin_skill_for_role("concurrent-dag-scheduling", ConsoleAgentRole::Implicit);
    assert!(scheduling.contains("自行执行或委派"));
    assert!(scheduling.contains("不以工具数量"));
    let delivery = ha_config::builtin_skill_for_role("internal-collaboration-ticket", ConsoleAgentRole::Implicit);
    for clause in ["deliveryVersion", "原会话", "handed_off", "verified_delivered"] {
        assert!(delivery.contains(clause));
    }
}
